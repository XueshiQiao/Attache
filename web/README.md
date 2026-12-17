# attache-web — the TUI in a browser

`attache-web` serves [the TUI](../tui/README.md) to a web page. Each browser
tab gets an `attache-tui` of its own on a pseudo-terminal, and the bytes
between the two cross a WebSocket untouched: what the TUI writes goes to
[xterm.js](https://xtermjs.org/), which parses and draws it, and what
xterm.js turns a key, a click or a paste into goes back down the pty. The
browser is the TUI's terminal, the way Ghostty is when it runs locally and
the way your local terminal is when it runs over ssh. Nothing here knows
what the TUI draws, and there is no second interface to keep in step with
it: whatever the TUI can do, the page can.

The one thing a byte stream cannot carry is the terminal's size, so the page
sends `resize <cols> <rows>` as a text message beside it and attache-web
turns that into a `TIOCSWINSZ` on the pty, which the TUI receives as
SIGWINCH.

Ensure `attache-host` is built and installed first (see
[../BUILDING.md](../BUILDING.md)), then build `attache-tui` and `attache-web`:

```sh
(cd ../tui && cargo build --release)
cargo build --release
target/release/attache-web                    # prints the address to open
target/release/attache-web -- -L some-name    # the TUI on another tmux server
```

From another machine, through ssh — attache-web listens on 127.0.0.1 only:

```sh
ssh -L 7380:127.0.0.1:7380 <host>     # then open the printed address on this machine
```

## What guards it

Anything that reaches the socket can type into every pane, so three checks
stand in front of the pty, each against a different intruder:

| check | stops |
|---|---|
| it listens on 127.0.0.1, and every request's `Host` must name a loopback address | another machine; a public site that rebinds its own domain to 127.0.0.1 |
| the WebSocket's `Origin` must be this server's own page | any other page open in the same browser connecting to `ws://127.0.0.1` |
| a token, sent as the first WebSocket message | another user or program on the same machine |

The token is 32 random bytes in `~/.local/state/attache/web-token`
(mode 600), kept between runs so a bookmarked address keeps working;
`--new-token` replaces it. It travels in the address's fragment
(`#token=…`), which a browser never sends to a server or puts in a
`Referer`; the page keeps it in `localStorage` for its own origin and takes it
out of the address bar.

There is no TLS. Exposing attache-web beyond 127.0.0.1 would need it, and
that is not done: ssh already brings encryption and a login.

## The TUI's process

- Started by its full path: `--tui PATH`, else `attache-tui` beside this
  program, else `~/.local/bin/attache-tui`, else this repository's
  `tui/target/release/attache-tui`.
- Its environment loses the variables that describe the terminal
  attache-web itself was started in (`TERM_PROGRAM`, `TERMINFO`, …), the
  `TMUX` pair (the TUI refuses to run inside a pane of the server it shows,
  and its terminal is the browser, not that pane) and the agent variables
  `guard reveal` refuses under. It gets `TERM=xterm-256color`,
  `COLORTERM=truecolor` and `TERM_PROGRAM=attache-web`, the name the TUI
  picks its picture protocol by (iTerm2's OSC 1337, which xterm.js's image
  addon draws).
- A closed tab is a closed terminal: SIGHUP, which ends the TUI and its own
  `tmux attach`; tmux and every agent keep running. SIGKILL only if it is
  still there five seconds later. SIGHUP is reset to its default in the
  child, because an ignored signal stays ignored across exec — run under
  `nohup`, attache-web used to hand the TUI an ignored SIGHUP (measured).
- Quitting the TUI (`Ctrl-] q`) closes the WebSocket with code 4000 and the
  page offers to start another.
- Nothing runs on a timer.

## The page

`assets/` is compiled into the binary: `index.html`, `app.js`, and xterm.js
6.0.0 with its fit, unicode11, image, clipboard and webgl addons in
`assets/vendor/` (from npm, licences in `LICENSES.txt`). Nothing is fetched
from a CDN, so the page works on a network that cannot reach one.

- xterm.js's **DOM renderer** is the default. The WebGL renderer can drop
  rows under software GL (while `term.buffer` holds them), so it is opt-in
  via `?renderer=webgl`.
- OSC 52 (the TUI's copy) writes the system clipboard; reading it back is
  refused, so nothing in a pane can read the clipboard through the page.
- Wide characters use the Unicode 11 table, the one closest to how the TUI
  and tmux count them.

## Known gaps

- The browser keeps some keys for itself (⌘W, ⌘T, ⌘N, Ctrl-W in some
  browsers); they never reach the page.
- xterm.js has no kitty keyboard protocol, so Shift+Enter arrives as a plain
  Enter.
- A dropped connection ends that tab's TUI at once; there is no grace period
  to reconnect into the same one.
