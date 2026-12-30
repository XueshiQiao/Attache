# How the phone talks to a host: what it does now, and what it should do

Written 2026-12-16 from two conversations with the owner. Opening a chat
page the phone has not opened before takes seconds, and the list that comes
up when a new window is made takes 3–5 seconds. Looking into why showed that
the phone opens a separate SSH channel for almost everything it follows.
This file records how the phone connects today, what was measured, what was
decided against, and the design it is moving to. It is the plan, not a
description of shipped code; each step below says when it lands.

## What was decided against first: a WebSocket instead of SSH

The owner asked on 2026-12-16 whether the phone and the TUI should talk over
a WebSocket long connection. Decided: no.

- The phone and the TUI never talk to each other. Both are clients of the
  same host: the same tmux server and the same attache-host files. They agree
  because there is one copy of everything, on the host.
- The connection is already long-lived and pushed: one SSH connection, and
  attache-host's watches send a line only when something changed.
- A WebSocket to the TUI would make the phone depend on the desktop, which
  the owner ruled out for everything core (agents, chat, input,
  notifications). A WebSocket to a daemon on the host, or through a relay,
  means writing pairing, tokens, TLS and a daemon that has to be installed
  and kept running — and it is still TCP, so a dropped connection or an app
  killed by Android is no better off.
- The terminal mode keeps SSH forever, so a WebSocket would be a second
  transport beside it, not a replacement.

Revised the same day, once Orca and Rex had been looked at: the plan below
does put a daemon on the host, but reaches it through SSH, so it needs
none of the pairing, tokens or TLS above; and its protocol is defined as
messages that can later travel over a WebSocket as well. What stays
decided against is a WebSocket in place of SSH, and any link to the TUI.

What was slow is not SSH itself but how many channels are opened on it and
how many round trips each thing costs. That is what the rest of this file is
about.

## Also decided against: a relay of our own, and a UDP transport for now

Looked into on 2026-12-30, after a video blaming SSH for 3 s of lag per
key. From documentation and from reading our code; nothing was measured.

- **No relay of our own (the owner's decision).** iroh (QUIC, hole
  punching, a relay as the fallback) would let a phone reach a computer
  without Tailscale, but that is what Tailscale already does, and serving
  people everywhere would take relays everywhere, which this project cannot
  run. Someone who cannot reach their computer uses Tailscale, which the app
  has built in.
- **QUIC does not make a key show sooner.** The key still takes a round
  trip, and QUIC doubles its wait on repeated timeouts as TCP does (RFC
  9002, 6.2.1). SSH3's own README says keystroke latency is unchanged. What
  hides the round trip is drawing the text locally, which the chat pages do.
- **SSH3 is not a version of SSH.** It is a research project whose two
  individual IETF drafts expired without being adopted; its last commit is
  from 2024-09, and the IETF's SSH group has new transports out of scope.
- **What QUIC would give** is streams that do not wait for each other's lost
  packets. Worth trying for the daemon's protocol only if the phone's log
  shows chat stalling for seconds while the round trip stays short.
- **Mosh** cannot use the built-in Tailscale: `tsnet-bridge/main.go` forwards
  TCP only (read in the code, not tried).

## Decided: big files may go through the person's own cloud storage

2026-12-30. The relay the owner's phone is usually on moves about 0.42 MB/s
(27.8 MB in 66 s), and no protocol changes that. The same file through cloud
storage, measured that evening from the owner's Mac: up in 3.5–6.6 s, back in
0.6–1.8 s. So a computer can be given its person's own storage
(`attache-host storage setup`; `host/README.md`, "Cloud storage"). It is not
a relay of ours: each person brings their own account, and without one
nothing changes.

```
the phone moves a file:
    if it is under 5 MB, or the connection goes through no relay
    (the same network, or Tailscale "direct"):
        over SSH, as now
    else if this computer has storage set up:
        through the storage, encrypted before it leaves; over SSH if that fails
    else:
        over SSH
```

Not "is it the same network": away from home but direct, the computer's own
upload is the limit either way. The phone has no setting for it; the keys and
the bill are the computer's.

**Built so far (attache-host 0.5.3):** the settings, the speed test, and
encrypted transfers both ways (`storage give`, `done`, `take`, `fetch`),
checked against real storage with a script playing the phone: 27.8 MB was
encrypted and up in 5.3 s, down in 0.7 s and the same after decrypting.

**The app uses it since b164.** It asks for each file which way it reaches
the host (`TailscaleManager.pathTo`), and only behind a Peer Relay or DERP
asks the host for the storage. A download the storage drops is carried on by
SFTP from the last whole piece. Checked on the emulator with a pretended
relay and a stand-in storage (`scripts/emulator-check.sh`), and measured the
same evening on the owner's phone on 5G behind the real relay: 27.8 MB in
5.7 s (4.0 s of it the host's encrypting and uploading), where the relay
takes 66 s. The "receive file" timing says `via=storage` and its speed. From
the phone to the host, there too: a 14.6 MB video in 5.7 s, about 35 s at
the relay's speed. A host reached through another
VPN or a jump host counts as having no relay, since the app cannot see one.

## What the phone does now

### What a host connection holds

Every channel below is on one SSH connection (one TCP stream through the
app's built-in Tailscale). Opening a channel needs no new handshake or
login, but it is about three round trips before the command runs: open the
channel, ask to run the command, wait for the answer. A comment in
`AttacheHost.kt` records about 1.5 s for that on the owner's relayed 5G
link, so roughly 0.5 s a round trip (inferred from that one measurement,
not measured again).

```
open for as long as the host is connected:
    1. the terminal's shell channel, a PTY running `tmux attach`, which
       ConnectBot draws the terminal from (SSH.kt, requestPty / requestShell)
    2. the `tmux -C` control channel; short commands go through it as
       run-shell, so they open no channel of their own (TmuxControl.kt)
    3. `attache-host agents --watch` for the agent list (AgentListViewModel.kt)
    4. `attache-host agents --watch` again, for notifications
       (AgentNotifications.kt, AgentWatcher) — the same stream as 3
    5. `attache-host usage --watch`, while the list or the drawer is shown
open for each chat page:
    6. `attache-host agents --watch --pane %N`: the agent's state and what is
       on its screen; closed when the page goes away
    7. `attache-host follow <kind> <transcript>`: the conversation; kept after
       the page goes away, for up to 8 conversations
       (Conversations.kt, KEEP = 8)
opened for a moment when the host connects:
    about 4 channels, one after another, to check attache-host's version,
    upload a newer one if needed, run `attache-host setup` and install the
    file-sending helper (TmuxControl.kt, installAttacheHost and
    installRemoteSendHelper); everything that uses attache-host waits for them
not on this connection:
    file downloads, which open a second SSH connection so a file cannot
    sit in front of every list update and tmux reply
```

How many agents run on the host does not change any of this: one watch
sends the whole list, the list line just gets longer. What changes the
count is how many chat pages have been opened:

| situation | channels open at once |
|---|---|
| looking at the list only | 5 |
| one chat page open | 7 |
| fifth new conversation opened | 5 + 1 + 5 = 11 |
| eight or more opened | up to 5 + 1 + 8 = 14 |

### OpenSSH allows 10 by default

`MaxSessions` in `sshd_config` limits how many session channels one
connection may have open, and exec channels are session channels. The
default is 10; this MacBook's `sshd_config` leaves it at the default. By the
table above, the phone passes 10 at about the fifth new conversation. What
that would look like:

```
with 10 channels open, a new chat page is opened:
    the phone asks for an 11th channel for `follow`
    sshd refuses it → streamOnce returns false
    → the page waits and tries again, and fails again
    → it shows "loading" or "no conversation" until an older channel closes
```

Not reproduced on the phone yet: the limit is from OpenSSH's documentation
and the count is from reading the code.

### Opening a chat page

```
a row in the list is tapped:
    the row already carries the transcript's path; nothing is asked first
    two new channels are opened, at the same time:
        `agents --watch --pane %N` and `follow claude <transcript>`
    each costs about 3 round trips (about 1.5 s) before anything comes back
    then `follow` sends the recent part of the conversation in one go
if the conversation is one of the 8 kept and the connection did not drop:
    `follow` is already running and the page fills at once
```

That is why a page opened before is quick and a new one is slow. Measured
on this MacBook on 2026-12-16, over its 24 conversations: the first part
`follow` sends is 37 KB at the least, 124 KB in the middle, 321 KB at the
most. On a relay of a few Mbit/s that is another 0.3–1 s.

### The list when a window is made

The "+" sheet lists the saved projects (`ProjectsPanel`,
`AttacheHost.projects` → `linesVia`):

```
three tmux commands on the control channel, each waiting for the last:
    1. run-shell "attache-host projects | tmux load-buffer -b <name> -"
    2. show-buffer -b <name>
    3. delete-buffer -b <name>   (in a finally block, also waited for)
= 3 round trips, about 1.5 s, and more when:
    other commands are queued ahead of them on the control channel
    a `follow` is sending 100–300 KB on the same TCP stream at that moment
    the host has just connected and the attache-host check is not done
```

On the host the work itself is nothing: measured on this MacBook,
`attache-host projects` takes 0.00 s and `attache-host agents` (24 agents)
0.03 s. The seconds are all round trips and waiting behind other traffic.

## What it should do: a daemon on the host, one channel to it

The owner's limit: one channel when only the chat mode is used, two at most
(the second being the terminal's).

```
only the chat mode used:   1 channel
the terminal mode used:    2 channels
```

Decided with the owner on 2026-12-16, after looking at Orca and Rex (below):

- **A daemon on the host, `attache-host daemon`**, which every client talks
  to. A first draft had one `attache-host session` per SSH channel instead,
  living and dying with it; a daemon was chosen because it keeps running
  when the phone drops (a reconnect picks up where it left, as Rex's
  does), serves the phone, the tablet and the TUI from one reading of the
  host instead of one watch each, and is the thing that would notice an
  agent finishing while no phone is connected, if notifications are ever
  pushed.
- **SSH is only the way in.** The phone opens one exec channel running
  `attache-host connect`, which joins that channel to the daemon's socket.
- **The protocol does not depend on the transport.** Requests, answers,
  subscriptions, cancelling, heartbeats and resuming are defined as
  messages; today they travel over the SSH channel, and the same messages
  can later travel over a WebSocket (a browser, a direct tailnet
  connection, a relay) without the daemon or the phone changing what they
  do.

### The shape

```
on the host:
    attache-host daemon runs on its own, listening only on a Unix socket
    (~/.local/state/attache/daemon.sock, mode 0600); no network port,
    so no accounts, tokens or TLS of its own
the phone connects to the host (SSH is the door):
    one SSH channel runs `attache-host connect`
        if no daemon is running, or it is older than connect:
            connect starts one, or has the old one replaced
        connect then passes the channel's bytes to daemon.sock and back
    everything else travels in that one channel
the TUI:
    this machine: straight to daemon.sock
    a remote host: the same `attache-host connect` over its ssh
```

`connect` runs a command rather than asking sshd to forward the socket,
because a command works on every sshd and through Tailscale SSH, while
socket forwarding can be switched off. Rex does both: it forwards the
socket and falls back to running a bridge (`rex __internal dial-stdio`).

### The messages

Every message carries an id, and the phone hands each answer or pushed
message to whatever asked under that id.

```
phone → host:
    {"id":1, "op":"watch", "what":"agents"}                 follow the agent list
    {"id":2, "op":"follow", "kind":"claude", "path":"…", "from":<row>}
                                                            follow a conversation,
                                                            from the row the phone has
    {"id":3, "op":"run", "args":["projects"]}               one question, one answer
    {"id":2, "op":"cancel"}                                 the page went away
    {"id":0, "op":"tmux", "cmd":"list-windows …"}           a command for tmux

host → phone:
    {"id":1, "t":"agents", …}                               pushed
    {"id":2, "t":"items", …}
    {"id":3, "t":"done", "lines":[…]}                       the answer
    {"id":0, "tmux":"%window-add @12"}                      tmux's notification, as it came
```

The first exchange is a `hello` each way: the protocol revisions each side
speaks (newest and oldest), the daemon's build, and an id the daemon picks
each time it starts, so a client knows when it is talking to a restarted
daemon and must subscribe again.

What each of today's channels and tricks becomes:

| now | with the daemon |
|---|---|
| the `tmux -C` channel | the daemon keeps one `tmux -C attach` per connected client and passes its lines through (step 2) |
| two `agents --watch` (list and notifications) | one subscription; and one reading of the host for every client |
| `usage --watch` | one subscription |
| a chat page's `watch --pane` and `follow` | two subscriptions, cancelled when the page goes away |
| short commands: run-shell, load-buffer, show-buffer, delete-buffer — 3 round trips | one `run`, 1 round trip |
| the check and install on connect, about 4 channels | the command that opens the channel is the check: `connect` runs only if attache-host there is new enough; only if not is a new one uploaded and the channel opened again |

On the host the processes stay as they are now: each subscription is a
child of the daemon (see "What was built for step 1").

The terminal keeps its own channel. ConnectBot draws the terminal straight
from an SSH shell channel, and putting those bytes inside the protocol
would mean rewriting that layer for no gain. It is opened when the
terminal mode is first used, not on connect. Files go on the second
connection (below).

### What gets faster

```
opening a new chat page:
    now:   two new channels, about 3 round trips each (in parallel),
           then the conversation's first part
    after: two messages into the open channel, then the first part
the list when a window is made:
    now:   3 round trips one after another, behind whatever is queued
    after: 1 round trip; 0 once the project list is pushed with the agent
           list (`agents --watch` already sends `tags` and `cards` lines
           when config.toml changes, and projects live in the same file)
coming back after the connection dropped:
    now:   every channel opened again, every conversation sent again
    after: one channel, the subscriptions sent again in one go, each
           conversation continuing from the phone's last row
```

### What it has to get right

1. **A big transfer must not hold up a small one.** In one channel, 300 KB
   of conversation could sit in front of an approval menu. The daemon
   keeps two queues per client: urgent messages (tmux replies, screens,
   answers) always go first; conversation rows go in slices of about 16 KB
   between them. Orca does the fuller version — 48 KiB chunks, a credit
   window per stream returned by acks, streams sent in turn — which is
   the next step only if the simple one is measured to fall short.
2. **One channel down is everything down, so coming back has to be
   cheap.** The phone keeps the list of what it subscribed to and sends it
   again in one go; a conversation continues from the row the phone has;
   the agent list and screens are small and are read again whole, which
   is what Rex does for its control connection (read the state again,
   drop events older than what was read).
3. **The phone's main thread waits on nothing** (`~/AGENTS.md` §12). One
   thread reads the channel, one writes it; the interface only puts
   messages on the writer's queue.
4. **Nothing changes about what is allowed.** Keys still go through
   attache-host's `input` checks, tmux is still targeted by id, and the
   daemon is woken by kqueue as the watches are now, never by a timer.

### Keeping the daemon alive, single and current

How Orca and Rex handle the same problems is in "How others do it" below;
this is what is taken from them, and why it can be simpler here: the
daemon holds no terminals (tmux does) and nothing it alone knows (the
cards and config.toml are files, and every subscription is said again on
reconnect). Restarting it loses nothing a client cannot ask for again.

```
an older daemon is running when a newer connect arrives:
    connect asks it to stop; it finishes what it is writing and exits;
    connect starts the new one; every client sees the new daemon's id
    in hello and subscribes again
    (Rex instead keeps the old server, because restarting it ends every
    terminal; Orca runs old and new side by side for the same reason —
    neither applies when tmux holds the terminals)
a client older than the daemon:
    hello names the revisions each side speaks; the daemon answers in
    the newest both know; fields are only added within a revision, as
    attache-host's protocol already does; a client too old for every
    revision is told so, and the phone says which side to update (Rex
    and Orca both do this)
only one daemon:
    it takes an flock on ~/.local/state/attache/daemon.lock before
    binding; the kernel drops the lock when the process dies, so a crash
    leaves no lock to clean; a socket file left behind is removed only by
    the one holding the lock (Rex: a lock with pid, start time and build;
    Orca: publish the socket by link-and-rename, never delete it on exit)
who starts it:
    `connect`, when there is none (Rex's CLI has the same --autostart);
    the TUI likewise on this machine; detached from the SSH session, as a
    tmux server started over ssh outlives it; no launchd or systemd job,
    as Rex's has no KeepAlive either
the desktop login (keychain):
    the daemon needs none; Rex's server needs none at all; Orca's headless
    server works around it with a key file on disk. Subscription usage,
    which does need the login, stays with the TUI over desktop.sock
```

### What was built for step 1 (attache-host 0.4.0)

`host/README.md` ("The daemon") has every field; in short:

```
a frame:   u32 length (of what follows) · u8 kind (1 control JSON, 2 data) · u32 stream · bytes
           over a WebSocket, later: one frame per message, without the length
streams:   the client picks the number; 0 is the connection itself
a stream:  `open {args, bulk?}` runs `attache-host <args>` as the daemon's child,
           its stdout comes back as data on that stream, then `exit`
```

Each stream is a child process, not a thread: every command the daemon
serves is then one already tested on its own, and a command that hangs or
crashes takes nothing else with it. Every watch ends when its stdin
closes, so a daemon that dies, however it dies, takes its children with
it.

### Steps

Each step ships on its own.

**Done, 2026-12-17 (attache-host 0.5.0, the app's b160):** step 1. The
phone opens `attache-host connect` on its main connection as soon as it has
found attache-host, and every watch (the list, notifications, usage, a chat
page's screen and conversation) is a stream of it, a conversation as bulk;
every question (`input`, projects, tags, renames…) is one request and one
answer instead of tmux's run-shell and two buffer round trips. While the
link is being opened a caller waits up to 3 s for it; if it cannot be had
the old ways serve. Checked on the emulator (`scripts/emulator-check.sh`):
the chat's watches are the daemon's children, not SSH channels of their
own. Files moved to the second connection over SFTP at the same time
(below).

| step | what | channels after it |
|---|---|---|
| 1 | `attache-host daemon` and `attache-host connect`; the protocol (hello, watch, follow from a row, run, cancel, heartbeat, resume); the phone's list, notifications, usage, chat pages and project list use it; leaving a chat page cancels its subscriptions | terminal + `tmux -C` + connect = 3, no longer growing with pages opened |
| 2 | `tmux -C` moves inside the daemon | 2 |
| 3 | the terminal's channel opens only when the terminal mode is used | 1 with the chat mode only, 2 with the terminal |

Later, each its own decision: the TUI reading through the daemon; the
same messages over a WebSocket; notifications pushed while the phone app
is closed. Not a relay for people without Tailscale (decided 2026-12-30,
above).

Step 1 removes most of the slowness: no channel handshake to open a page,
the project list in 0–1 round trips, and no way to reach the 10-channel
limit.

Each step is checked on both sides: attache-host against a `-L` tmux server
in its own tests, and on the phone by counting the channels actually open
and timing "open a new chat page" and "tap +" before and after.

## The second connection: a long-lived lane beside the first

Decided with the owner on 2026-12-17. A file being sent must never delay
the chat, and only a second TCP connection keeps it out of the chat's
queue (channels of one SSH connection share one TCP stream, so whatever
is already in its buffers goes first). The owner then asked for more than
a transfer pipe: a lane that stays open and carries many kinds of things,
the phone's own log being the first, so that on the computer the app's
behaviour can be read as it happens, during development and after.

```
connection A (interactive, must be fast):
    the terminal, tmux -C, attache-host connect for the chat
connection B (background, may be slow), opened right after A, kept as
long as A is, opened again when it drops:
    one channel: attache-host connect, the same daemon and protocol
    a channel for a file only while one is moving (SFTP, below)
```

B signs in the way the transfer connection already does: with the keys
already loaded and the saved password, never asking, and only to a host
key already saved for that host.

### Kinds: one mechanism for everything that is not a command

The daemon routes messages by their `kind`, a name. A new kind needs a
handler on whichever side does something with it, and nothing else: no
new connection, no change to the frame, the daemon or the other kinds.

```
a device:   a client that says who it is in its hello:
            hello {protocol, device: {id, name, app}}
            id is the phone's own random id, kept across restarts

post {kind, body}                        one-way, on stream 0, from anyone
    the daemon stamps it with from (the device's id) and at (ms)
    if the host has a handler for the kind: the handler gets it
        log: appended to ~/.local/state/attache/devices/<id>/log
    every client subscribed to the kind gets it as it came
    a subscriber more than 256 KB behind misses posts rather than
    holding up the device

subscribe {kinds: [..] | "*", device?}   on stream 0; replaces the last one

call {to?, kind, args?}                  on stream N, from a client on the host
    to a device (by id, else the one that connected last)
    the daemon opens a stream of its own on that device's connection
    and sends call {kind, args} on it; what the device sends on that
    stream comes back on N, data and then exit, like a command's output
    cancel on N reaches the device; the device leaving ends N with
    exit {why: "the device left"}; no device: exit {why: "no device"}

devices                                  on stream 0
    answered with devices {list: [{id, name, app, since}]}
```

Kinds the phone has at first:

| kind | direction | what |
|---|---|---|
| `log` | phone → host, post | the app's log lines (its own `logcat`, so system messages and crashes too), from a buffer kept since the app started, so what happened before B was up arrives too |
| `state` | host → phone, call | what the app is doing: version, hosts and their connections, the screen shown |

On the computer, for a person or an agent:

```
attache-host device list                       the devices connected now
attache-host device logs [--device ID] [-n N] [--follow]
attache-host device call <kind> [--args JSON] [--device ID]
```

A log can hold addresses and host names. It is written only on that
person's own host, and an agent reading it through these commands is
under the privacy guard like any other command's output.

### Files on B: the SFTP protocol, answered by attache-host

**Done, 2026-12-17 (attache-host 0.5.0, b160).** The second connection is
kept for as long as the main one (it was opened per download before); a
file opens a channel on it running `attache-host sftp`. The SSH library's
SFTP client is internal to it and its public entry asks sshd for the
subsystem, so the app has its own small client (`SftpChannel`: open, read,
write, fstat, close). 16 requests of 32 KB in flight; a session that drops
is replaced and the transfer carries on from the last byte confirmed,
giving up only after 3 failures in a row that moved nothing. The old ways
(a `cat` connection, a perl upload on the main connection) are used only
when SFTP cannot start at all. Giving way to the chat is not built: the
file is no longer on the chat's connection, which was the main conflict;
whether the two connections still crowd each other is to be measured.

A file goes on its own channel of B, speaking SFTP (version 3, what
OpenSSH speaks), answered by `attache-host sftp` started as a command, not
by sshd's SFTP subsystem: a host whose sshd has SFTP switched off, or no
`sftp-server`, or one in an odd place, still works, and a failure is ours
to read. The phone uses the SFTP client in its SSH library on that
channel (`SftpClientImpl.create` takes an open session; the library's own
`openSftp` is that plus asking for the subsystem). Reads and writes are
by offset, so a transfer resumes where it stopped, and the client keeps
several requests in flight, matched to their answers by id.

Giving way to the chat, measured before it is built: download 50 MB while
pinging the chat's daemon, and see how much the round trip grows. Only if
it grows by more than a few hundred milliseconds does the phone limit
what is in flight, LEDBAT's way:

```
queueing = this request's round trip − the smallest seen lately
window   = requests in flight, 32 KB each, at least 1, at most 64
each answer: queueing < 100 ms → window grows by about one per round trip
             else             → window shrinks in proportion
the chat doing something (a message sent, a page opened): window to 1
             for a few seconds, then it grows back as above
```

## How others do it

Looked into on 2026-12-16. Orca is open source, so it was read from its
code (stablyai/orca at commit 89f4d29e). Rex is not; it was read from
Superlogical's documentation, the API reference built into the server
binary (the same text it serves as `llms.txt`), two community clients
(hecspc/rex-radar, nathanmauro/rex-app), and the processes of the Rex
installed on this MacBook. "Inferred" marks what was not read anywhere.

### Orca (Stably AI)

- **One WebSocket per phone and host, everything inside it.** JSON
  requests `{id, method, params}`, replies `{id, ok, result|error}`, and
  long-lived subscriptions keyed by their id (`terminal.subscribe`,
  `agentSession.subscribe`, `notifications.subscribe`, …). Terminal output
  rides the same socket as binary frames with a 16-byte header carrying a
  stream id and an opcode (output, snapshot, input, resize, ack, pause).
- **Two ways to reach the desktop.** Directly, plain `ws://` on port 6768
  over the LAN or Tailscale; or through Stably's relay, which both sides
  dial out to and which splices the two sockets. A phone on the relay
  probes the direct addresses and moves to the direct path when it can.
  Paired by a QR code holding the address, a device token and the
  desktop's public key.
- **Their own end-to-end encryption on top of both paths** (X25519, HKDF,
  per-direction keys, a counter per frame), so the relay sees ciphertext.
  Using the relay needs an Orca account; its code is public but the
  deployment is not, so self-hosting it is not practical (inferred).
- **Flow control.** Output in chunks of at most 48 KiB, a credit window
  per stream (512 KiB growing to 2 MiB) and per connection (2–8 MiB)
  returned by acks, at most 256 KiB queued per stream, streams sent in
  turn. The phone can pause a stream or slow it down when it is out of
  sight.
- **Resume.** A terminal resumes from the count of output the phone
  already has, replayed from a ring buffer; when that is gone, a fresh
  snapshot. Keystrokes carry sequence numbers, and the desktop answers
  applied / unknown / resend. Ping every 10 s, dead after 25 s.
- **Terminal content.** The desktop runs a headless terminal emulator per
  PTY and sends a snapshot plus raw output; the phone draws it with
  xterm.js in a web view. Chat is a separate structured stream.
- **Notifications while the app is closed** go through Stably's push
  gateway (APNs, FCM for Android), and the title and body pass through it
  in plain text.
- **On the computer**, Electron's main process serves the phone and a
  detached daemon owns the PTYs. Quitting the desktop app drops the phone.

### Rex (Superlogical, the Ghostty team)

- **A server that owns the terminals, run by launchd.** On this MacBook:
  one `rex server run --listen unix://…/server.sock --web`, whose parent is
  launchd, registered as the job `com.superlogical.rex.server.<hash>` and
  running since the machine started; Rex.app itself was not running. Each
  pane is a child of the server (`/usr/bin/login … rex-login zsh` → zsh),
  as each pane is a child of the tmux server here. It keeps its sessions in
  an SQLite file (`servers/<hash>/snapshot/snapshot.db`), so they outlive a
  restart of the server (inferred from the name). It had no TCP or UDP
  socket open: only its Unix socket, since no remote access was set up.
- **The server only listens on its Unix socket. Three ways in from
  elsewhere:**
  1. SSH: `rex` runs on the far machine and talks to that machine's socket
     — one SSH session carries a client's whole conversation with the
     server. This is the same shape as `attache-host connect` below.
  2. Tailscale built into the server and into the iOS app; plain HTTP over
     the tailnet, owner only by default.
  3. Pairing through Superlogical's relays: WireGuard with a pre-shared
     key, both sides dialling out, moving to a direct connection when the
     network allows. Paired by a QR link (one-time token, 5 minutes) and a
     six-digit code compared on both screens; the device's key is then its
     only credential.
- **What travels.** One control WebSocket per client (`rex.control.v1`):
  JSON requests and responses with ids, and events numbered by `seq`;
  keystrokes go up here as calls. Plus one data WebSocket per pane on
  screen (`rex.data.terminal.v1`), server to client only, opened with a
  one-use ticket: a snapshot of the whole terminal in Ghostty's format,
  then the raw bytes. Over Tailscale or a pairing, all of them are inside
  one tunnel.
- **Resume.** The control connection resumes with a token within a grace
  period (60 s per rex-app's notes); events missed meanwhile are not
  replayed — the client reads the state again and drops events older than
  what it read. A data stream resumes from the exact byte count the client
  has (about 1 MiB kept per stream); beyond that, a fresh snapshot.
- **Agent state** comes from the programs themselves with OSC 7501 — the
  Program Status Protocol that attache-host's `program` field already
  passes on. No push to phones yet; Superlogical's docs name it as
  possible later work, so a phone knows only while connected.

### How they keep their daemon alive, single and current

Asked as a second question the same day, the same way: Orca from its
source, Rex from the strings in its server binary and Rex.app, its docs,
rex-app's protocol notes and its files on this MacBook (read only).

| problem | Orca | Rex |
|---|---|---|
| an update while the daemon runs | the old daemon keeps running; each daemon protocol version has its own socket, pid and token files, so old and new run side by side; new terminals start on the new one, an old one is stopped only when idle; live terminals are handed to the new daemon only where that is proven safe | updating Rex.app never touches the server, which runs from its own copy (`RexServer/Versions/<build>`); updating the server is a separate step the person confirms, and it ends every terminal; programs come back through saved resume commands (`claude --resume <id>`) |
| clients of another version | runtime protocol v3, oldest compatible v2; a peer too old is blocked and the phone shows an update screen; most changes are additive behind capability names | `hello` carries `api_revision` and `api_min_revision`, the newest common one is used, and the server translates for older clients; with none in common it closes and says which side to update |
| only one, and after a crash | a daemon publishes its socket by linking a private name and renaming it into place after proving the old one dead; never deletes the socket on exit; pid records checked through the daemon's own hello, so a reused pid is not mistaken for it | one state folder per endpoint (the SHA-256 of the socket URL); a lock holding pid, start time and build; `runtime.json` with pid, process start and a random id per run; a stale socket is removed at start |
| who starts it | the app or the headless server, through `launchctl bootstrap` without KeepAlive (or a detached fork); the client restarts it, at most 5 times a minute; it outlives quitting the app | a LaunchAgent without KeepAlive; the CLI starts a missing server by default (`--autostart`); over ssh it forwards the far socket, falls back to `rex __internal dial-stdio`, and starts a server there if none runs; it outlives quitting the app |
| timers | agent state from hooks and OSC 7501, but process tables are still sampled every 5 s (30 s idle) and a few other checks run on timers | terminals read with kqueue, agent state from OSC 7501 in the output; pairing status is polled once a second by clients; a port watcher may run on a timer (not confirmed) |
| the desktop login (keychain) | the desktop app keeps secrets in the keychain; the headless server seals them with a key file on disk, and says that anyone who can read the files can open them; `orca serve` over ssh with nobody logged in fails unless switched to the headless server | none: its state is plain 0600 files, and its docs say encrypting them is planned |

### What it means for the plan here

```
one connection per phone, everything multiplexed in it, ids and subscriptions:
    both do it → the design above is the usual one
    Rex even does it over SSH the same way: a program on the far side
    joining the SSH session to the local server's socket
resume from what the client already has, else a fresh copy:
    both do it → a conversation continues from the phone's last row;
    the agent list and screens are read again whole (they are small)
large output must not starve small messages:
    Orca: chunks plus credit per stream → slices plus an urgent queue here
    is the simpler form of the same thing; add credit only if measured need
the thing that owns the terminals runs on its own:
    Rex: a launchd server; Orca: a daemon beside Electron
    here tmux owns the terminals; the daemon above only reads the host
    for its clients, so restarting it costs nothing a client cannot ask
    for again
their own tunnel and relay instead of SSH:
    both add one so the phone works without the person setting anything up
    here SSH plus the app's built-in Tailscale already covers that for the
    owner; a relay for people without Tailscale was decided against on
    2026-12-30 (see above)
notifications while the phone app is closed:
    Orca runs a push gateway, Rex has none → a separate question here too
```

## Also found: closing the agent on screen leaves the chat page

Not about the connection, found while reading the same code. In a chat
page's drawer, closing an agent through its long-press menu goes back to
the list when the agent closed is the one the page shows
(`AgentChatScreen.kt`, `onNavigateBack()` after `viewModel.close`). The
owner finds that wrong: only a window was closed. Proposed: switch to the
agent looked at most recently before it (`RecentAgents`), and go back to
the list only when there is none. Waiting for the owner's choice.
