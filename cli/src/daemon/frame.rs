//! The daemon's messages, and how they are cut out of a byte stream.
//!
//! A message is a frame: a kind, the stream it belongs to and its bytes.
//! On a byte stream (the SSH channel, the Unix socket) each frame is sent
//! after its length; over a transport that keeps messages apart, such as a
//! WebSocket, a frame would be one message and the length is left out. That
//! is the whole of what the protocol asks of its transport.
//!
//! ```text
//! u32 length (big-endian) of everything after it, at least 5
//! u8  kind     1 = control: the bytes are one JSON object
//!              2 = data: bytes a stream's command printed, in order
//! u32 stream   (big-endian) 0 = the connection itself
//! ... bytes
//! ```

use serde_json::Value;
use std::io::{self, Read};

/// The largest frame either side accepts. Data frames are cut at [`CHUNK`],
/// so only a control frame could come near it, and none has a reason to.
pub const MAX_FRAME: usize = 1 << 20;

/// What one data frame carries at most: small enough that an urgent frame
/// waits behind at most this much of a conversation on a slow phone link.
pub const CHUNK: usize = 16 * 1024;

const HEADER: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Control = 1,
    Data = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub stream: u32,
    pub bytes: Vec<u8>,
}

impl Frame {
    pub fn control(stream: u32, message: &Value) -> Frame {
        Frame { kind: Kind::Control, stream, bytes: message.to_string().into_bytes() }
    }

    pub fn data(stream: u32, bytes: &[u8]) -> Frame {
        Frame { kind: Kind::Data, stream, bytes: bytes.to_vec() }
    }

    /// The JSON object of a control frame; None for data, or for bytes that
    /// are not one JSON object.
    pub fn message(&self) -> Option<serde_json::Map<String, Value>> {
        if self.kind != Kind::Control {
            return None;
        }
        match serde_json::from_slice(&self.bytes) {
            Ok(Value::Object(o)) => Some(o),
            _ => None,
        }
    }

    /// The control message's `op`, or "" when there is none.
    #[cfg(test)]
    pub fn op(&self) -> String {
        self.message()
            .and_then(|m| m.get("op").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default()
    }

    /// The frame as it goes on a byte stream, length first.
    pub fn encode(&self) -> Vec<u8> {
        let len = (HEADER + self.bytes.len()) as u32;
        let mut out = Vec::with_capacity(4 + len as usize);
        out.extend_from_slice(&len.to_be_bytes());
        out.push(self.kind as u8);
        out.extend_from_slice(&self.stream.to_be_bytes());
        out.extend_from_slice(&self.bytes);
        out
    }
}

/// Reads the next frame. `Ok(None)` when the stream ended cleanly between
/// two frames; an error when it ended inside one or the frame is not one
/// this side accepts (a length out of bounds, an unknown kind). After an
/// error the stream is out of step and the connection has to be dropped.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Frame>> {
    let mut len = [0u8; 4];
    if !read_all_or_none(r, &mut len)? {
        return Ok(None);
    }
    let len = u32::from_be_bytes(len) as usize;
    if !(HEADER..=MAX_FRAME).contains(&len) {
        return Err(invalid(format!("frame length {len} out of bounds")));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    let kind = match body[0] {
        1 => Kind::Control,
        2 => Kind::Data,
        k => return Err(invalid(format!("unknown frame kind {k}"))),
    };
    let stream = u32::from_be_bytes([body[1], body[2], body[3], body[4]]);
    body.drain(..HEADER);
    Ok(Some(Frame { kind, stream, bytes: body }))
}

/// Fills `buf`; false when the stream had already ended before its first
/// byte, an UnexpectedEof error when it ended part way.
fn read_all_or_none(r: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) if got == 0 => return Ok(false),
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "stream ended inside a frame")),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn invalid(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    /// A reader that hands out one byte per call, as a slow socket may.
    struct Trickle(Cursor<Vec<u8>>);
    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }

    /// A reader that is interrupted by a signal before every byte.
    struct Interrupted(Cursor<Vec<u8>>, bool);
    impl Read for Interrupted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 = !self.1;
            if self.1 {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "signal"));
            }
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }

    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::ConnectionReset, "reset"))
        }
    }

    #[test]
    fn a_frame_comes_back_as_it_went() {
        let frames = vec![
            Frame::control(0, &json!({"op": "hello", "protocol": [1, 1]})),
            Frame::data(7, b"{\"t\":\"agents\"}\n"),
            Frame::data(u32::MAX, b""),
        ];
        let mut bytes = Vec::new();
        for f in &frames {
            bytes.extend(f.encode());
        }
        let mut r = Cursor::new(bytes);
        for f in &frames {
            assert_eq!(read_frame(&mut r).unwrap().as_ref(), Some(f));
        }
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn the_length_counts_kind_stream_and_bytes() {
        let e = Frame::data(0x01020304, b"ab").encode();
        assert_eq!(e, vec![0, 0, 0, 7, 2, 1, 2, 3, 4, b'a', b'b']);
    }

    #[test]
    fn a_frame_read_one_byte_at_a_time_is_whole() {
        let f = Frame::control(3, &json!({"op": "open", "args": ["agents", "--watch"]}));
        assert_eq!(read_frame(&mut Trickle(Cursor::new(f.encode()))).unwrap(), Some(f));
    }

    #[test]
    fn a_signal_in_the_middle_is_read_through() {
        let f = Frame::data(1, b"xyz");
        assert_eq!(read_frame(&mut Interrupted(Cursor::new(f.encode()), false)).unwrap(), Some(f));
    }

    #[test]
    fn an_end_inside_the_length_is_an_error() {
        let e = read_frame(&mut Cursor::new(vec![0, 0])).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn an_end_inside_the_body_is_an_error() {
        let mut b = Frame::data(1, b"hello").encode();
        b.truncate(b.len() - 2);
        let e = read_frame(&mut Cursor::new(b)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_length_too_small_for_the_header_is_refused() {
        let e = read_frame(&mut Cursor::new(vec![0, 0, 0, 4, 1, 0, 0, 0])).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_length_over_the_limit_is_refused_before_reading_it() {
        let len = (MAX_FRAME as u32 + 1).to_be_bytes();
        let e = read_frame(&mut Cursor::new(len.to_vec())).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_frame_at_the_limit_is_accepted() {
        let f = Frame::data(1, &vec![b'x'; MAX_FRAME - HEADER]);
        assert_eq!(read_frame(&mut Cursor::new(f.encode())).unwrap(), Some(f));
    }

    #[test]
    fn an_unknown_kind_is_refused() {
        let e = read_frame(&mut Cursor::new(vec![0, 0, 0, 5, 9, 0, 0, 0, 1])).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_failing_reader_passes_its_error_on() {
        assert_eq!(read_frame(&mut Broken).unwrap_err().kind(), io::ErrorKind::ConnectionReset);
    }

    #[test]
    fn a_control_frame_reads_as_its_object_and_op() {
        let f = Frame::control(0, &json!({"op": "ping", "n": 4}));
        assert_eq!(f.op(), "ping");
        assert_eq!(f.message().unwrap()["n"], 4);
    }

    #[test]
    fn data_or_bytes_that_are_not_an_object_have_no_message() {
        assert!(Frame::data(0, b"{\"op\":\"ping\"}").message().is_none());
        let not_object = Frame { kind: Kind::Control, stream: 0, bytes: b"[1]".to_vec() };
        assert!(not_object.message().is_none());
        assert_eq!(not_object.op(), "");
        let not_json = Frame { kind: Kind::Control, stream: 0, bytes: b"{".to_vec() };
        assert!(not_json.message().is_none());
        let no_op = Frame::control(0, &json!({"n": 1}));
        assert_eq!(no_op.op(), "");
    }
}
