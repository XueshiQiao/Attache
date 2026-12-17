//! What the daemon has to send one client, and in what order.
//!
//! Everything for a client goes down one connection, so a conversation's
//! first 300 KB could sit in front of an approval menu. The order is:
//!
//! ```text
//! urgent frames (hello, pong, bye)                 first, in order
//! else a frame of a stream that is not bulk        streams taken in turn
//! else a frame of a bulk stream (a conversation)   streams taken in turn
//! ```
//!
//! A stream's own frames keep their order, and its last frame (`exit`)
//! comes after all of its data. Frames are at most [`super::frame::CHUNK`]
//! of data, so an urgent frame waits behind at most one of them.
//!
//! A stream may have at most [`LIMIT`] bytes waiting; the thread reading
//! its command waits until the client has taken some, so the command waits
//! on its pipe instead of the daemon holding a slow phone's backlog.

use super::frame::Frame;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Condvar, Mutex};

pub const LIMIT: usize = 256 * 1024;

#[derive(Default)]
struct Lane {
    frames: VecDeque<Frame>,
    bytes: usize,
    bulk: bool,
    finished: bool,
}

/// The order itself, without threads: what [`Outbox`] keeps under its lock.
#[derive(Default)]
pub struct Queue {
    urgent: VecDeque<Frame>,
    lanes: BTreeMap<u32, Lane>,
    last_served: [Option<u32>; 2],
    closed: bool,
}

impl Queue {
    /// Starts a stream's lane; a stream pushed to without one is not bulk.
    pub fn open(&mut self, stream: u32, bulk: bool) {
        if !self.closed {
            self.lanes.entry(stream).or_default().bulk = bulk;
        }
    }

    pub fn push_urgent(&mut self, f: Frame) {
        if !self.closed {
            self.urgent.push_back(f);
        }
    }

    pub fn push(&mut self, stream: u32, f: Frame) {
        if self.closed {
            return;
        }
        let lane = self.lanes.entry(stream).or_default();
        lane.bytes += f.bytes.len();
        lane.frames.push_back(f);
    }

    /// Queues a stream's last frame; its lane goes once that is sent.
    pub fn finish(&mut self, stream: u32, f: Frame) {
        if self.closed {
            return;
        }
        self.push(stream, f);
        self.lanes.get_mut(&stream).expect("pushed").finished = true;
    }

    /// Bytes of `stream` not yet taken.
    pub fn pending(&self, stream: u32) -> usize {
        self.lanes.get(&stream).map_or(0, |l| l.bytes)
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Drops everything waiting; after this only `last`, if given, is sent,
    /// and pushes are ignored.
    pub fn close(&mut self, last: Option<Frame>) {
        self.urgent.clear();
        self.lanes.clear();
        self.urgent.extend(last);
        self.closed = true;
    }

    pub fn next(&mut self) -> Option<Frame> {
        if let Some(f) = self.urgent.pop_front() {
            return Some(f);
        }
        for bulk in [false, true] {
            if let Some(f) = self.take_from(bulk) {
                return Some(f);
            }
        }
        None
    }

    /// The next frame of the class, from the first stream after the one
    /// served last that has something, wrapping round.
    fn take_from(&mut self, bulk: bool) -> Option<Frame> {
        let last = self.last_served[bulk as usize];
        let ready = |(_, l): &(&u32, &Lane)| l.bulk == bulk && !l.frames.is_empty();
        let after = last.and_then(|last| self.lanes.range(last + 1..).find(ready).map(|(id, _)| *id));
        let id = after.or_else(|| self.lanes.iter().find(ready).map(|(id, _)| *id))?;
        self.last_served[bulk as usize] = Some(id);
        let lane = self.lanes.get_mut(&id).expect("found");
        let f = lane.frames.pop_front().expect("not empty");
        lane.bytes -= f.bytes.len();
        if lane.finished && lane.frames.is_empty() {
            self.lanes.remove(&id);
        }
        Some(f)
    }
}

/// A [`Queue`] shared by the threads that fill it and the one that sends.
#[derive(Default)]
pub struct Outbox {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl Outbox {
    pub fn with<T>(&self, f: impl FnOnce(&mut Queue) -> T) -> T {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let out = f(&mut q);
        self.changed.notify_all();
        out
    }

    /// Queues a data frame, first waiting while the stream has [`LIMIT`] or
    /// more waiting. False once the outbox is closed: the reader can stop.
    pub fn push_data(&self, stream: u32, f: Frame) -> bool {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        while !q.closed && q.pending(stream) >= LIMIT {
            q = self.changed.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        if q.closed {
            return false;
        }
        q.push(stream, f);
        self.changed.notify_all();
        true
    }

    /// The next frame to send, waiting for one; None once the outbox is
    /// closed and its last frame sent.
    pub fn next(&self) -> Option<Frame> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(f) = q.next() {
                self.changed.notify_all();
                return Some(f);
            }
            if q.closed {
                return None;
            }
            q = self.changed.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    fn d(stream: u32, text: &str) -> Frame {
        Frame::data(stream, text.as_bytes())
    }

    fn drain(q: &mut Queue) -> Vec<(u32, String)> {
        std::iter::from_fn(|| q.next()).map(|f| (f.stream, String::from_utf8(f.bytes).unwrap())).collect()
    }

    #[test]
    fn urgent_frames_go_before_any_stream() {
        let mut q = Queue::default();
        q.push(1, d(1, "a"));
        q.push_urgent(Frame::control(0, &json!({"op": "pong"})));
        assert_eq!(q.next().unwrap().stream, 0);
        assert_eq!(q.next().unwrap().stream, 1);
        assert!(q.next().is_none());
    }

    #[test]
    fn streams_are_taken_in_turn() {
        let mut q = Queue::default();
        for t in ["a1", "a2", "a3"] {
            q.push(1, d(1, t));
        }
        for t in ["b1", "b2"] {
            q.push(5, d(5, t));
        }
        q.push(9, d(9, "c1"));
        let order: Vec<String> = drain(&mut q).into_iter().map(|x| x.1).collect();
        assert_eq!(order, ["a1", "b1", "c1", "a2", "b2", "a3"]);
    }

    #[test]
    fn the_turn_continues_after_the_stream_served_last() {
        let mut q = Queue::default();
        q.push(1, d(1, "a1"));
        q.push(2, d(2, "b1"));
        assert_eq!(q.next().unwrap().stream, 1);
        q.push(1, d(1, "a2"));
        // 2 is after 1, so it is 2's turn even though 1 has more.
        assert_eq!(q.next().unwrap().stream, 2);
        assert_eq!(q.next().unwrap().stream, 1);
    }

    #[test]
    fn bulk_streams_wait_for_every_other_stream() {
        let mut q = Queue::default();
        q.open(2, true);
        q.push(2, d(2, "conversation 1"));
        q.push(2, d(2, "conversation 2"));
        q.push(3, d(3, "screen"));
        assert_eq!(q.next().unwrap().stream, 3);
        assert_eq!(q.next().unwrap().stream, 2);
        q.push(4, d(4, "answer"));
        assert_eq!(q.next().unwrap().stream, 4, "a frame queued later still goes before bulk");
        assert_eq!(q.next().unwrap().stream, 2);
        assert!(q.next().is_none());
    }

    #[test]
    fn bulk_streams_take_turns_among_themselves() {
        let mut q = Queue::default();
        q.open(1, true);
        q.open(2, true);
        q.push(1, d(1, "x1"));
        q.push(1, d(1, "x2"));
        q.push(2, d(2, "y1"));
        let order: Vec<String> = drain(&mut q).into_iter().map(|x| x.1).collect();
        assert_eq!(order, ["x1", "y1", "x2"]);
    }

    #[test]
    fn a_streams_last_frame_comes_after_its_data_and_frees_the_lane() {
        let mut q = Queue::default();
        q.open(1, true);
        q.push(1, d(1, "row"));
        q.finish(1, Frame::control(1, &json!({"op": "exit", "code": 0})));
        assert_eq!(q.next().unwrap().bytes, b"row");
        assert_eq!(q.next().unwrap().op(), "exit");
        assert!(q.lanes.is_empty());
        // The id can be used again, and is not bulk unless opened so.
        q.push(1, d(1, "again"));
        assert!(!q.lanes[&1].bulk);
    }

    #[test]
    fn a_finished_lane_with_nothing_queued_stays_until_its_frame_is_sent() {
        let mut q = Queue::default();
        q.finish(4, Frame::control(4, &json!({"op": "exit"})));
        assert_eq!(q.lanes.len(), 1);
        q.next();
        assert!(q.lanes.is_empty());
    }

    #[test]
    fn pending_counts_the_bytes_not_yet_taken() {
        let mut q = Queue::default();
        assert_eq!(q.pending(1), 0);
        q.push(1, d(1, "abc"));
        q.push(1, d(1, "de"));
        assert_eq!(q.pending(1), 5);
        q.next();
        assert_eq!(q.pending(1), 2);
    }

    #[test]
    fn closing_drops_everything_but_the_last_frame_and_ignores_pushes() {
        let mut q = Queue::default();
        q.push(1, d(1, "lost"));
        q.push_urgent(Frame::control(0, &json!({"op": "pong"})));
        q.close(Some(Frame::control(0, &json!({"op": "bye"}))));
        q.push(1, d(1, "late"));
        q.push_urgent(Frame::control(0, &json!({"op": "pong"})));
        q.open(2, true);
        q.finish(3, Frame::control(3, &json!({"op": "exit"})));
        assert!(q.is_closed());
        assert_eq!(q.next().unwrap().op(), "bye");
        assert!(q.next().is_none());
        assert!(q.lanes.is_empty());
    }

    #[test]
    fn closing_without_a_last_frame_sends_nothing() {
        let mut q = Queue::default();
        q.push(1, d(1, "lost"));
        q.close(None);
        assert!(q.next().is_none());
    }

    #[test]
    fn the_sender_waits_for_a_frame_and_ends_when_closed() {
        let o = Arc::new(Outbox::default());
        let sender = {
            let o = o.clone();
            std::thread::spawn(move || std::iter::from_fn(|| o.next()).map(|f| f.bytes).collect::<Vec<_>>())
        };
        std::thread::sleep(Duration::from_millis(20));
        assert!(o.push_data(1, d(1, "one")));
        o.with(|q| q.close(Some(d(0, "last"))));
        let sent = sender.join().unwrap();
        // "one" was either sent before the close or dropped by it; "last" always comes.
        assert_eq!(sent.last().unwrap(), b"last");
        assert!(sent.len() <= 2);
    }

    #[test]
    fn a_stream_over_the_limit_waits_until_the_client_takes_some() {
        let o = Arc::new(Outbox::default());
        let big = vec![b'x'; LIMIT];
        assert!(o.push_data(1, Frame::data(1, &big)));
        let reader = {
            let o = o.clone();
            std::thread::spawn(move || o.push_data(1, d(1, "more")))
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!reader.is_finished(), "the reader must wait while the stream is over the limit");
        // Another stream is not held up by it.
        assert!(o.push_data(2, d(2, "other")));
        assert_eq!(o.next().unwrap().stream, 1);
        assert!(reader.join().unwrap());
        assert_eq!(o.with(|q| q.pending(1)), 4);
    }

    #[test]
    fn closing_releases_a_waiting_reader() {
        let o = Arc::new(Outbox::default());
        assert!(o.push_data(1, Frame::data(1, &vec![0; LIMIT])));
        let reader = {
            let o = o.clone();
            std::thread::spawn(move || o.push_data(1, d(1, "more")))
        };
        std::thread::sleep(Duration::from_millis(20));
        o.with(|q| q.close(None));
        assert!(!reader.join().unwrap());
        assert!(o.next().is_none());
        assert!(!o.push_data(3, d(3, "after")));
    }
}
