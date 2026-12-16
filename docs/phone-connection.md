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
  same host: the same tmux server and the same attache-cli files. They agree
  because there is one copy of everything, on the host.
- The connection is already long-lived and pushed: one SSH connection, and
  attache-cli's watches send a line only when something changed.
- A WebSocket to the TUI would make the phone depend on the desktop, which
  the owner ruled out for everything core (agents, chat, input,
  notifications). A WebSocket to a daemon on the host, or through a relay,
  means writing pairing, tokens, TLS and a daemon that has to be installed
  and kept running — and it is still TCP, so a dropped connection or an app
  killed by Android is no better off.
- The terminal mode keeps SSH forever, so a WebSocket would be a second
  transport beside it, not a replacement.

What was slow is not SSH itself but how many channels are opened on it and
how many round trips each thing costs. That is what the rest of this file is
about.

## What the phone does now

### What a host connection holds

Every channel below is on one SSH connection (one TCP stream through the
app's built-in Tailscale). Opening a channel needs no new handshake or
login, but it is about three round trips before the command runs: open the
channel, ask to run the command, wait for the answer. A comment in
`AttacheCli.kt` records about 1.5 s for that on the owner's relayed 5G
link, so roughly 0.5 s a round trip (inferred from that one measurement,
not measured again).

```
open for as long as the host is connected:
    1. the terminal's shell channel, a PTY running `tmux attach`, which
       ConnectBot draws the terminal from (SSH.kt, requestPty / requestShell)
    2. the `tmux -C` control channel; short commands go through it as
       run-shell, so they open no channel of their own (TmuxControl.kt)
    3. `attache-cli agents --watch` for the agent list (AgentListViewModel.kt)
    4. `attache-cli agents --watch` again, for notifications
       (AgentNotifications.kt, AgentWatcher) — the same stream as 3
    5. `attache-cli usage --watch`, while the list or the drawer is shown
open for each chat page:
    6. `attache-cli agents --watch --pane %N`: the agent's state and what is
       on its screen; closed when the page goes away
    7. `attache-cli follow <kind> <transcript>`: the conversation; kept after
       the page goes away, for up to 8 conversations
       (Conversations.kt, KEEP = 8)
opened for a moment when the host connects:
    about 4 channels, one after another, to check attache-cli's version,
    upload a newer one if needed, run `attache-cli setup` and install the
    file-sending helper (TmuxControl.kt, installAttacheCli and
    installRemoteSendHelper); everything that uses attache-cli waits for them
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
`AttacheCli.projects` → `linesVia`):

```
three tmux commands on the control channel, each waiting for the last:
    1. run-shell "attache-cli projects | tmux load-buffer -b <name> -"
    2. show-buffer -b <name>
    3. delete-buffer -b <name>   (in a finally block, also waited for)
= 3 round trips, about 1.5 s, and more when:
    other commands are queued ahead of them on the control channel
    a `follow` is sending 100–300 KB on the same TCP stream at that moment
    the host has just connected and the attache-cli check is not done
```

On the host the work itself is nothing: measured on this MacBook,
`attache-cli projects` takes 0.00 s and `attache-cli agents` (24 agents)
0.03 s. The seconds are all round trips and waiting behind other traffic.

## What it should do: one channel, `attache-cli session`

The owner's limit: one channel when only the chat mode is used, two at most
(the second being the terminal's).

```
only the chat mode used:   1 channel
the terminal mode used:    2 channels
```

### The idea

When the host connects, the phone opens one exec channel and runs
`attache-cli session` on the host. It runs until the connection ends. The
phone writes requests to its stdin, one JSON line each, and it writes
answers and pushed lines to stdout. Every line carries an id, and the phone
hands each line to whatever asked under that id.

```
phone → host:
    {"id":1, "op":"watch", "what":"agents"}                 follow the agent list
    {"id":2, "op":"follow", "kind":"claude", "path":"…"}    follow a conversation
    {"id":3, "op":"run", "args":["projects"]}               one question, one answer
    {"id":2, "op":"cancel"}                                 the page went away
    {"id":0, "op":"tmux", "cmd":"list-windows …"}           a command for tmux

host → phone:
    {"id":1, "t":"agents", …}                               pushed
    {"id":2, "t":"items", …}
    {"id":3, "t":"done", "lines":[…]}                       the answer
    {"id":0, "tmux":"%window-add @12"}                      tmux's notification, as it came
```

What each of today's channels and tricks becomes:

| now | with `session` |
|---|---|
| the `tmux -C` channel | `session` starts `tmux -C attach` on the host and passes its lines through |
| two `agents --watch` (list and notifications) | one subscription, shared |
| `usage --watch` | one subscription |
| a chat page's `watch --pane` and `follow` | two subscriptions, cancelled when the page goes away |
| short commands: run-shell, load-buffer, show-buffer, delete-buffer — 3 round trips | one `run`, 1 round trip |
| the check and install on connect, about 4 channels | the command that opens the channel is the check: if attache-cli there is new enough it becomes the session; only if not is a new one uploaded and the channel opened again |

On the host this is also fewer processes: each subscription is a thread in
one attache-cli, not a process of its own.

The terminal keeps its own channel. ConnectBot draws the terminal straight
from an SSH shell channel, and putting those bytes inside `session` would
mean rewriting that layer for no gain. It is opened when the terminal mode
is first used, not on connect. Downloads keep their second connection.

### What gets faster

```
opening a new chat page:
    now:   two new channels, about 3 round trips each (in parallel),
           then the conversation's first part
    after: two lines written into the open session, then the first part
the list when a window is made:
    now:   3 round trips one after another, behind whatever is queued
    after: 1 round trip; 0 once the project list is pushed with the agent
           list (`agents --watch` already sends `tags` and `cards` lines
           when config.toml changes, and projects live in the same file)
```

### What it has to get right

1. **A big transfer must not hold up a small one.** In one channel, 300 KB
   of conversation could sit in front of an approval menu. The host keeps
   two queues: urgent lines (tmux replies, screens, command answers) always
   go first; conversation rows go in slices of about 16 KB between them.
   This is better than now, where SSH lets the host send up to 2 MB ahead
   on every channel.
2. **One channel down is everything down, so coming back has to be
   cheap.** The phone keeps the list of what it subscribed to and sends it
   all again in one go after a reconnect, and a conversation continues from
   the row the phone already has instead of being sent whole again.
3. **The phone's main thread waits on nothing** (`~/AGENTS.md` §12). One
   thread reads the channel, one writes it; the interface only puts lines
   on the writer's queue.
4. **Nothing changes about what is allowed.** Keys still go through
   attache-cli's `input` checks, tmux is still targeted by id, and
   subscriptions are woken by kqueue as the watches are now, never by a
   timer.

### Steps

Each step ships on its own.

| step | what | channels after it |
|---|---|---|
| 1 | attache-cli gets `session` (subscribe, run, cancel, heartbeat); the phone's list, notifications, usage, chat pages and project list use it; the two agent watches become one; leaving a chat page cancels its subscriptions | terminal + `tmux -C` + session = 3, no longer growing with pages opened |
| 2 | `tmux -C` moves inside the session, passed through by attache-cli | 2 |
| 3 | the terminal's channel opens only when the terminal mode is used | 1 with the chat mode only, 2 with the terminal |

Step 1 removes most of the slowness: no channel handshake to open a page,
the project list in 0–1 round trips, and no way to reach the 10-channel
limit.

Each step is checked on both sides: attache-cli against a `-L` tmux server
in its own tests, and on the phone by counting the channels actually open
and timing "open a new chat page" and "tap +" before and after.

The TUI could later reach remote hosts through the same session; it is not
part of these steps.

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
     server. This is the same shape as `attache-cli session`.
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
  Program Status Protocol that attache-cli's `program` field already
  passes on. No push to phones yet; Superlogical's docs name it as
  possible later work, so a phone knows only while connected.

### What it means for the plan here

```
one connection per phone, everything multiplexed in it, ids and subscriptions:
    both do it → the `attache-cli session` design above is the usual one
    Rex even does it over SSH the same way: one session, a program on the
    far side talking to the local server
resume from what the client already has, else a fresh copy:
    both do it → a conversation continues from the phone's last row;
    the agent list and screens are read again whole (they are small)
large output must not starve small messages:
    Orca: chunks plus credit per stream → slices plus an urgent queue here
    is the simpler form of the same thing; add credit only if measured need
the thing that owns the terminals runs on its own:
    Rex: a launchd server; Orca: a daemon beside Electron
    here that is the tmux server, already; `session` needs no daemon,
    it lives as long as the phone's SSH channel
their own tunnel and relay instead of SSH:
    both add one so the phone works without the person setting anything up
    here SSH plus the app's built-in Tailscale already covers that for the
    owner; a relay is a separate question, only for people without
    Tailscale (see the WebSocket section above)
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
