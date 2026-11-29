# attache (terminal) — prototype

Attaché as a program that runs in a terminal: a rail of tmux sessions and
windows on the left, a real `tmux attach` on the right. tmux owns every
session, window and pane; quitting attache, or losing the ssh connection it
runs over, leaves all of them running.

```sh
cargo build --release
target/release/attache                 # the default tmux server
target/release/attache -L some-name    # another server (tests: always a throwaway one)
```

Run it directly in Terminal, Ghostty or iTerm2. Inside a pane of the server
it would show, it refuses (it would draw itself inside itself).

## Keys

`Ctrl-]` and then:

| key | does |
|---|---|
| `n` / `p` (or ↓ / ↑) | next / previous window, across sessions in rail order |
| `1`–`9` | that window of the current session |
| `s` / `S` | next / previous session |
| `c` | new window in the current session |
| `b` | hide / show the rail (tmux gets the full width) |
| `q` | quit attache; tmux and everything in it keep running |
| `Ctrl-]` | a literal `Ctrl-]` to the pane |

Mouse: a click on a window row opens it, a click on a session name opens the
session, a click on its ▾ folds it. In the content half the mouse goes to
tmux (with `mouse on`, clicking tmux's own status line switches windows).

## How it is put together

| file | what it does |
|---|---|
| `cluster.rs` | folds emoji sequences into one cell, as tmux does (below) |
| `embed.rs` | alacritty_terminal runs `tmux attach` on a pty and keeps its screen; each frame copies that grid into the content half |
| `control.rs` | one `tmux -C attach -f no-output,ignore-size` client: the rail's lists come from it and every rail click becomes a command on it |
| `input.rs` | keys, mouse and paste re-encoded the way tmux expects them, following the modes tmux set on the emulator |
| `outer.rs` | asks the outer terminal its colours once at startup (OSC 10/11, ended by DA1) |
| `model.rs` | the parsed `list-sessions` / `list-windows` / `list-clients` replies |
| `tmux.rs` | finds tmux by full path, one-shot commands, version and id checks |

Rules kept from the Mac app (see the repository's `AGENTS.md`): tmux is
targeted by id only; any notification is answered by reading the lists
again through the control client, so nothing runs on a timer; the control
client attaches only after `tmux attach` has drawn, so attache's own
terminal is the first client and answers a pane's background-colour
question; colours are also reported with `refresh-client -r` (tmux ≥ 3.5);
no connection is made while the tmux binary and server versions differ.

## Measured (2026-11-29, tmux 3.6a, with a throwaway tmux as the outer terminal)

- typing, CJK and emoji input and output; vi with arrow keys (application cursor mode)
- pane splits, copy mode, `display-popup` — the two the old Mac pane renderer could never draw
- clicking rail rows; clicking a window in tmux's own status line with `mouse on`
- bracketed paste; copy in tmux copy mode reaching the outer terminal as OSC 52
- resizing the outer terminal; hiding the rail gives tmux the full width
- the control client has no say in window size (`ignore-size`)
- destroying the shown session moves to another one; `prefix d` quits attache
- **0 forks, 0 execs in 15 s** of a running attache (kqueue `NOTE_FORK` on its pid)
  while windows were added, renamed and killed and text was typed
- the "inside its own server" refusal
- Shift+Enter, Esc, Alt+b, Enter and the arrows reaching a program in a pane
  with the owner's `extended-keys on` / `csi-u` (bytes read in the pane)

## Not yet measured

- a real Terminal.app / Ghostty / iTerm2: the colour probe, true colour, mouse, OSC 52 there
- the version-mismatch refusal, and a tmux ≤ 3.5 server (octal-escaped replies)

## Emoji sequences

alacritty_terminal places every code point on its own, while tmux 3.6 gives
`👍🏽`, `👨‍👩‍👧`, `🇸🇬`, `❤️`, `1️⃣` and the like one two-column cell each; the
disagreement moved the rest of the line and made a click or a selection show
a different picture. `cluster.rs` sits between the parser and the emulator
and folds each sequence into the cell tmux gave it. Its tests hold the widths
measured on tmux 3.6a; `cargo test` runs them.

## Keys that a legacy terminal cannot tell apart

attache asks the outer terminal for the kitty keyboard protocol's first level
(`disambiguate`), so Shift+Enter arrives as itself, and passes it to tmux as
`ESC[13;2u`; tmux hands it on in the pane's own format (`extended-keys`).
Without the request, Shift+Enter did nothing at all in the owner's terminal —
inferred, not captured: crossterm drops the `ESC[27;2;13~` form, and a plain
CR would have sent the message instead. A terminal without the protocol (Terminal.app) ignores
the request; whether its Shift+Enter can be told from Enter is not measured.
