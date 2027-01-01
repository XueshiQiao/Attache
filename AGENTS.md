# AGENTS.md

Notes for an agent picking this project up. Read [README.md](README.md) first
for what the app does; this file is about how to work on it without breaking
the things that were expensive to get right.

## The one idea

tmux owns everything. The clients own nothing.

Window lists, which window is active, pane layouts, pane sizes, scrollback,
window names — every one of those lives in tmux and arrives as a control mode
notification. A client renders what it is told and translates clicks into
tmux commands. It never predicts, never caches a value tmux could contradict,
and never applies a change locally before tmux confirms it.

That is what makes `tmux attach` from an ordinary terminal agree with the
TUI and the phone, and it is the invariant to protect. If a feature seems to
need locally authored state, look for the tmux format variable that already
holds it. The exceptions are named where they are made (the TUI's own rail
order, below).

## Layers

Three clients, one reader on every host:

```
attache-host (host/)     on every host: reads agents, conversations, screens, tags,
                       projects, icons, the privacy guard; the only thing that
                       knows what an agent's screen or files mean
attache-tui (tui/)     the desktop client: a rail of every host's windows beside a
                       plain `tmux attach` of the current one, drawn by tmux itself
attache-web (web/)     the TUI in a browser tab; a byte carrier, not released
the Android app        ~/Code/AttacheAndroid; reads hosts through attache-host too
```

**The phone works only beside the TUI.** The owner's rule, 2026-12-17:
the Android app is not used on its own; the computers it reads have
Attaché's TUI installed, and installing the TUI installs attache-host
(Homebrew's `attache` has both; the TUI puts attache-host on every remote
host it reads, `tui/src/install.rs`). So the APK carries no attache-host
builds and the phone installs nothing on a host: it looks for attache-host
where the TUI or Homebrew put it, checks the version is at least the one
the phone needs, and otherwise says to install the TUI. The TUI and attache-host
ship and install together, whatever the way in — Homebrew, a TUI built
from source (it installs its own on start), any installer added later —
so a computer with the TUI has the attache-host the TUI came with. Later,
perhaps: the phone, once in over SSH, installs the TUI on a computer that
has none (not done yet). This replaces the
earlier rule that the phone must install everything it relies on itself;
before it, the APK carried a build for every platform (59 MB of a 60 MB
APK) and uploaded 12 MB to a host whenever the phone's was newer.

The Mac app was removed on 2026-12-09 (issue #52), in one commit;
`git log` before that date has it, its Swift checks and its design notes, if
it is ever wanted again.

**The scheme's colours are reported to tmux, and that is the other appearance
write.** A program in a pane that follows the terminal's background — Claude
Code's `auto` theme — asks with OSC 11 and tmux answers for the terminal: from
the first client on the session in attach order, with a control client counted
as black. So every pane was told "dark" over a light scheme, or whatever
Ghostty.app's theme was while it was attached first. The TUI's connections send
`refresh-client -r` (tmux ≥ 3.5) for every pane with the scheme's foreground
and background, which outranks every client. A report changes only what tmux
*answers*, so on a colour change — and whenever new panes are reported, since
a program that asked first was told dark and is never told again otherwise —
the global `window-style` is also read and written straight back: that is the
one command a control client can send that makes tmux tell running programs
(mode 2031) to ask again, and it flags every pane on the server without
changing any value. Not `set-option -gwa window-style ''`, which looks like the
same thing without the read and appends a comma each time.

**attache-host is the only source of what an agent is doing.** Everything
about agents comes from attache-host (`host/`, protocol in `host/README.md`), the
same binary every client reads through: which pane runs which agent and what
it is doing (`agents --watch`, one per host), the conversation (`follow`), and
what is on the screen (`agents --watch --pane`). A client renders none of that
knowledge itself — when it seems to need some, the knowledge belongs in the
CLI, where the phone gets it too. The TUI installs the CLI on each host it
reads agents on (`tui/src/install.rs`, `~/.local/bin/attache-host`, never over
a newer one), from the builds `host/build-all.sh` puts in `host/dist/` — so run
that script before building the TUI.

**Saved projects are attache-host's too, and they live on the host.** A
project is a folder and the command to start in it, kept in the host's
`~/.config/attache/config.toml` (its `[[project]]` tables) so a window can be
closed and made again from any client. The folder is a folder on that
machine and the phone has to read the same list, so only attache-host
touches them. One `config.toml` per machine holds everything a person
writes — the owner's rule, 2026-12-09, issue #51 — and every program that
writes it takes `~/.local/state/attache/config.lock`. A client names a project by id and nothing
else — the folder and the command are the person's free text, and only
attache-host, on the host, hands them to tmux (`project open`). Nothing about a project is authored or kept in a client.

**Window tags live on the host, in attache-host's files, never in a client.** A tag ("Follow
up", "Daily") marks a window worth coming back to; a window with none is one
that can be closed when it is done. The owner's "session" means an agent
conversation, which is a tmux *window*, so tags are on windows, not on tmux
sessions. Which tags exist (id, name, colour) is attache-host's, in the
host's `~/.config/attache/config.toml` (`[[tag]]`), so the phone lists the same ones.
Which window carries which is on attache-host's cards, every card of the
window (0.3.36, issue #51): it has to survive a restart of tmux, and the
owner's rule is that nothing which must survive one is kept in tmux. A
client sets it with `attache-host tag window @N <ids>` and reads it, and
the tag list, from the `cards` and `tags` lines its `agents --watch`
sends whenever either file changes — so a change on the phone arrives
without anything asking on a timer and without a tmux option to
subscribe to.
Tags are also how the rail is grouped now, instead of tmux sessions
(issue #50): the TUI lists chips under the title, in two columns like
Finder's tags — All, each tag, Untagged — and lists only the windows they let through, by the
owner's rule in `tui/src/tag_filter.rs` (All clears the rest, several
tags show the union, the last tag off is All again). Which chips are lit
is the client's own state, like a folded session; each window's entry is
drawn exactly as without them. The TUI's rail has no sessions at all
(the owner's rule, 2026-12-08): every window of a host is in one list
whichever tmux session holds it, in an order that is the TUI's own
(`HostState::order`) — dragging reorders that list and sends tmux
nothing, so tmux's sessions and indexes stay whatever the person made
them. The order is written onto attache-host's cards (`restore order`,
`rail_order`) after every drag and read back from them (`restore`'s
`order`) when the TUI starts, so it survives the TUI quitting and tmux
restarting. A window made from the rail goes into the current window's
session and carries the lit tags, so it lands in the list being looked
at. This is the one place the "tmux owns everything" rule gives way, on
the owner's word.

**A window's name is its pane's title, by one rule on every client.** The
rail does not show the tmux window name (the owner's rule, 2026-12-04): the
TUI and the phone both name a window by `host/README.md`'s "A
window's name" — the name a person gave the pane (on its card, sent in
the `cards` line), else the agent's `topic`, else its
`label`, else the program running — so one window reads the same
everywhere. What a title *means* (Claude's `✳`, `Claude Code` meaning
"untitled", a shell's `user@host:folder`) is decided in attache-host and
nowhere else; `WindowName` only orders the answers. Rename is `attache-host
rename` on the agent's pane, else the active one, and Restore Title gives
it back; Return on an unchanged name renames nothing, because a rename also
stops the agent ever retitling the pane.

**Project icons are chosen by the person, never found.** The picture
beside a window comes from the `[[icon]]` tables of `~/.config/attache/config.toml` on the host
(folder → image, emoji or letters and colour; the deepest folder wins),
read through `attache-host icons` and written by hand or by an agent
following [docs/project-icons.md](docs/project-icons.md). Neither the
apps nor attache-host search a repository for an icon — the owner ruled
that out on 2026-12-03: which picture a project gets is theirs to choose.
A folder with no entry gets its repository's initials on a colour worked
out from the name.

**A repository's pull requests and issues are attache-host's too.** `attache-host
github` (0.3.24, protocol in `host/README.md`) lists them for the repository a
window's folder is in and reads one of them, through `gh` on that host with
that host's login — the folder and the login are both the host's, and the
TUI (`tui/src/github.rs`, the first client to show them) and the phone
are to draw the same lines. A client draws rows and
names commands; it does not call GitHub, parse `gh` or keep a token. There is
no watch on purpose: each ask starts a `gh`, so a client asks when the person
opens the list, filters, opens an item or asks again, and never on a timer.

**What survives a restart of tmux is attache-host's cards, not tmux.**
tmux keeps every option in the server's memory and starts its ids again
with a new server, so a reboot took every window's tags, every renamed
title, the Files pins, the rail's session order — and, because
tmux-resurrect re-runs `claude …` as a new conversation, which
conversation each pane held (2026-12-08, issue #49). attache-host keeps a
card per pane in `~/.local/state/attache/restore/cards.json` (JSON,
unknown keys kept), refreshed by `agents --watch` with every pane list it
reads; when resurrect writes a save, the watch writes down which line is
which card. After a restart it takes the last save written before the
server's `#{start_time}`, pairs line k with the k-th pane the new server
made (resurrect rebuilds in the save's order; measured: 23 lines,
`%1`…`%23`), checks folder and program, and only then moves the card to
its new pane, its tags and name with it. Conversations are resumed by
`restore resume`, into a pane whose agent has not had a turn; the TUI asks
for every waiting card on its own as soon as the cards are matched
(`resume_after_tmux_restart`, on unless set to false — the owner's choice,
2026-12-14, after the menu below went unnoticed; resuming only starts the
agent on its saved conversation, nothing reaches a model until someone
writes in it). A card no pane holds any more (closed
before the restart, or not brought back) can be opened again as a new
window, its tags, title and conversation with it (`restore reopen`). The
TUI offers both: "Resume Previous Conversation" on a window's menu, and on
the rail's own menu "Resume Conversations From Before the Restart" and
"Reopen From Before the Restart". The cards are the source, not a copy:
tmux holds none of it. Nothing is configured:
resurrect's files are only read, no hook is installed. `host/README.md` has
the file format and every rule; `docs/restore-after-restart.html` walks
through the real timeline.

**The privacy guard is attache-host's too, per host.** It keeps IP
addresses, email addresses, keys and words the owner names out of every
agent's conversation: values become placeholders (`⟦ip:7f3a9c⟧`) before a
model sees them and are put back only when a command runs or a file is
written, on that host (issue #43). The rules, the vault of real values,
the events and the agents' hooks or mod all live on the host and only
attache-host touches them; a client's settings and its placeholder display
only name commands. Every view of a conversation — chat
rows, tool steps, docks, the rail — shows the real value on a tint where
the model saw a placeholder, with the placeholder in the tooltip, and
copying copies the value (the owner's choice, 2026-11-16). Values come
from `guard reveal` on the conversation's own host, are held in memory
only, and are never logged. `guard reveal` refuses inside an agent's
environment — so a client starts attache-host without those variables, in
case it was itself started from an agent's shell. And since a client draws
real values, an agent's screenshot of a chat page carries
them into that agent's conversation: check before taking one.

**No key reaches an agent on the strength of what this app was shown.** Every
key and message goes through `attache-host input`, which names the screen it is
for (`--if approval:<fp>`, `--if panel[:<fp>]`, `--if working`) and reads the
screen again holding the pane before pressing anything. A key in the wrong
place can cost the session its prompt cache — an Esc on the idle prompt is
half of the two that open Claude's rewind menu, a Tab turns thinking on or
off, a message pasted into a picker ends with an Enter that chooses — and the
owner ruled every path to that a severe bug. Do not add a `send-keys` to an
agent pane anywhere else.

**An agent opens its own panes with `attache-host pane`, and is never told
about tmux.** The owner's rule, 2026-12-31: an agent has no mouse for the
menus, so `pane open`, `wait`, `read`, `say`, `close` do for it what they do
for the person, and that is all it knows — a pane is `p42`, and neither an
answer nor the skill that teaches it (`host/skill/SKILL.md`, installed by
`attache-host setup`) names tmux. When an agent lacks something, add a verb;
do not put a tmux command in the skill. It never takes the person's keyboard,
types over their draft, closes a pane it did not open, or answers another
agent's permission question. `host/README.md`, "Panes for agents", has the
rules.

**Another app asks through `attache-host ask`, and there is no `attache://`.**
Decided 2027-01-01 (`docs/ask-from-outside.md`): a link on any web page could
start an agent with a stranger's words. What was selected comes in on stdin or
as one argument and is never made part of a command line; the new window opens
behind the one in front, and the terminal comes forward only when `--show` or
`attache-host show` asks.

**A message that was not sent is never lost.** The owner's rule, 2026-12-29,
after long messages dictated on the phone were cleared and then refused: a
client lets go of what the person typed only when attache-host has said
`{"sent":true}`. Refused, the words are back in the box they were typed in,
attachments too; with no answer at all it may have been sent, which is said,
and the words stay until the conversation shows them.

## Rules that are not style preferences

**Target tmux by id, never by name.** `$10`, `@25`, `%42`. Names are arbitrary
user text interpolated into a command line; ids match `[$@%]\d+` and cannot
carry a quote, a space, or a newline. This removes command injection as a
category rather than escaping around it. `TmuxCommand.quote` exists for the one
place real text has to be sent — renaming — and nothing else should need it.

**Every preference goes in `~/.config/attache/config.toml`.** One file per
machine, the owner's rule (2026-12-09, issue #51): a file the person who owns
these settings can read, edit, diff, put in a dotfiles repository and restore
by hand. Each program changes only its own lines, under the shared lock
`~/.local/state/attache/config.lock`; what a program makes for itself goes
under `~/.local/state/attache/`, never beside the file.

**No web view, anywhere, for anything.** No `WKWebView`, no `import WebKit`,
no Android `WebView`, not as a renderer for one widget and not "only as a
drawing engine with JavaScript off". The owner ruled this on 2026-11-15 and
put it this way: the chat page is exactly the kind of view a web view suits,
and it was built natively on purpose — so a web view will not come in through
the side door for a diagram, a table, a preview or anything else. A feature
that can only be had with one is a feature this app does not have. What
prompted the ruling is the worked example: Mermaid diagrams were first drawn
by loading attache-host's SVG into a web view, because AppKit's `NSImage`
ignores the SVG's `<style>` element; that was thrown out and attache-host
draws the PNG itself. When native drawing cannot show something, move the
rendering to attache-host and ship pixels, or leave the content as text. The
same rule holds in the Android app.

**Nothing long-running starts processes on a timer; it waits to be told.**
The owner ruled this on 2026-11-23: a loop that asks again and again whether
anything changed is not acceptable, however slow its period. On macOS every
fork and every exec advances the kernel's boot-wide 32-bit pidversion
counter, and when it passes 2^31 launchd refuses every new process its
service lookups ("Sandbox restriction") until a reboot — which happened on
2026-11-20 after 46 days up, with `agents --watch` running `ps`, `list-panes`
and `capture-pane` every 0.5 s for each of 21 chat pages. `host/src/watch.rs`
is the pattern: kqueue on the pane's tty, `/dev`, the processes and the
agents' own files, and tmux asked only after one of them spoke. A safety-net
pass may run, once a minute, and must say why it exists. Measure a change
here by counting the processes a quiet watch starts in a minute (kqueue
`NOTE_FORK` on it is exact); the answer is zero.

**The TUI refreshes usage itself** (the owner's
requirement, 2026-11-30): it refreshes through AIUsageKit's Rust crate itself, in its
own process. It installs
attache-host itself, on this machine and on every host (`tui/src/install.rs`).

**The phone's usage needs a program in the desktop login: the TUI.** attache-host on the phone's SSH channel cannot read the keychain, so
it asks over `~/.local/state/attache/desktop.sock` for a refresh
(`usage.refresh`; the numbers travel through AIUsageKit's cache), and the
TUI's `tui/src/desktop.rs` answers; whichever TUI is there first listens,
the others leave the socket alone, and a TUI tries again each time its terminal gains the focus, so the
next one looked at takes over when the listener quits. A TUI started over
SSH never listens.

Usage refreshing is the one stated exception, because nothing tells anyone
the numbers moved: they move only by asking the providers. Every program
that shows usage takes its share (AIUsageKit's design — whoever asks first
refreshes the shared cache for all), at most every five minutes and only
while someone is looking: the TUI asks once at start, then only while its
terminal has the focus (`tui/src/aiusage.rs`; decided 2026-11-30,
XueshiQiao/Attache#45). A young cache means the ask starts no process at all.
The TUI's `Cargo.toml` pins the AIUsageKit revision; other programs that
use the library write the same shared cache, so move the pin deliberately.

**Start every program by its full path.** A bare name goes to `posix_spawnp`,
which tries each PATH folder in turn, and on macOS each try that misses still
makes a process and discards it: with tmux in the 19th of 42 PATH folders, one
`tmux` cost 19 processes (measured 2026-11-23; `tmux::binary` now resolves the
path once). These dead-on-arrival processes live well under a millisecond, so
sampling a process's children misses them; count `NOTE_FORK` instead.

**Never attach a long-lived tmux control client just to listen.** tmux answers
a program's background-colour query (OSC 11) from the first client in its
list, and a control client answers black (measured on 3.6a: a session with no
client gives no answer, one with only a control client gives
`rgb:0000/0000/0000`), so a listener attached to every session would tell
Claude's `auto` theme "dark" wherever the TUI is not showing that session.
The TUI's own control clients are safe only because they report the real
colours with `refresh-client -r`.

**Anything destructive needs a confirmation and separate wording.** Killing a
window is its own menu item, worded as what it is, and asks first. A window
may have an agent mid-run; there is no undo.

## Building and running

```sh
(cd host && cargo build --release && ./build-all.sh)   # attache-host, and the builds for remote hosts
(cd tui && cargo build --release)
tui/target/release/attache-tui                        # outside the tmux server it shows
```

`BUILDING.md` has the details, `tui/README.md` the TUI's own.

**The terminal version is called the TUI, and its binary is `attache-tui`.**
Say "the TUI" for it, never "the terminal version" or plain `attache`
(the owner's naming, 2026-11-30). It is a client of its own — its own crate
(`tui/`), binary and process — beside the phone, and like
it it reads the host through attache-host, which it starts by full path as
child processes; it links none of attache-host's code.

**The TUI is put in front of the owner with
`tui/reload.sh`, not by asking them to restart it.** It builds and makes
every running attache-tui of that build exec the new binary in its own tab
(SIGUSR1; see `tui/README.md`), and prints, per pid, that it is on the new
build — that line is the "restarted" this file's global rule asks for. The
owner asked for this on 2026-11-29: quitting, retyping the command and
closing a tab behind a confirmation, after every change, was the cost.

**`attache-web` puts the TUI in a browser, and it is only a byte carrier.**
It is kept but not released (the owner, 2026-12-09).
Its own crate (`web/`, see `web/README.md`): one `attache-tui` per browser
tab on a pty, the pty's bytes carried over a WebSocket to xterm.js and back,
with the terminal size as the one message beside them. It must never grow an
interface of its own — the page is a terminal and nothing else, so the rule
against web views is kept in spirit as well as letter, and every feature
arrives by being in the TUI. It listens on 127.0.0.1 only, behind a Host
check, an Origin check and a token; reaching it from elsewhere is `ssh -L`'s
job, not a TLS listener's.

## Verifying a change

Reading the code is not verification. These actually work:

**`restore` has one, and it reboots a tmux server of its own.**
`host/tests/step8_restore.rs` starts an `-L` server with fake agents (bash
copies named `claude` and `agy`, made-up conversation ids, a throwaway
HOME), sets tags, titles, a Files pin and a session order, lets
`agents --watch` write the cards and snapshot a save written the way
resurrect writes one, kills the server, rebuilds a second one line by line
the way resurrect does (a pane of its own first), closes a window so the
ones after it move, adds a later save the rebuild did not use, and checks
that the watch puts everything back on the right windows and that
`restore resume` hands each agent its conversation — and refuses a pane
whose agent has had a turn. Every tmux command in it carries `-L` and
`-f /dev/null`. Mutation, measured 2026-12-08: reading the newest save
instead of the one before the server started fails it, so does dropping
the `resume_pending` guard, moving the line→pane base by one, or dropping
the trailing-`;` escape. Run after touching `host/src/restore.rs`, the
pane list in `host.rs`, or the recorder in `watch.rs`:

```sh
(cd host && cargo test --test step8_restore)
```

**`pane` has one, with made-up Claudes on servers of its own.**
`host/tests/step14_panes.rs` runs the commands as an agent would (its
`$TMUX_PANE`, a scratch HOME, an `-L` server) against a bash named `claude`
that takes a paste, writes the session file and the transcript, and can ask a
permission. It holds where panes go, that the keyboard and a zoom stay the
person's, that a prompt of several lines arrives whole, that `wait` returns
for the answer to the latest message and tells a question once, that Ctrl-C
ends a command and not its pane, that a quiet wait starts no tmux at all, and
that nothing printed names tmux. Mutation, measured 2026-12-31: tidying the
records by a pane list read before the lock fails the three-at-once case;
real Claudes found that one first. Run after touching `host/src/panes.rs`,
`Ear` in `watch.rs`, or `send_message` in `input.rs`:

```sh
(cd host && cargo test --test step14_panes)
```

**`ask` has three, for its three sides.** `host/tests/step15_ask.rs` runs the
command as a launcher would (outside tmux, next to no environment) against
`step14`'s made-up Claude: a selection of 20 KB with quotes, `$(…)` and line
breaks arrives whole and as one message, the window in front stays, a draft is
given once and never typed, and what an agent that asks first was not told
waits for the person. `Tools/TuiAskCheck/run_check.py` holds the draft, `--show`
and `show` in the real TUI, and that a TUI in the background leaves the words
alone. `integrations/qduo/check_plugin.py` runs the plugin through QDuo's own
`cli plugin run` with a stand-in attache-host. Run the first after touching
`host/src/ask.rs`, `show.rs`, `ready` or `hand_over` in `panes.rs`, or `paste`
in `input.rs`; the second after `summon.rs` or the drafts in `chat/mod.rs`:

```sh
(cd host && cargo test --test step15_ask)
Tools/TuiAskCheck/run_check.py
integrations/qduo/check_plugin.py
```

**The TUI's rail without sessions has one, and it drives the real TUI.**
`Tools/TuiRestoreCheck/run.sh` runs the TUI in a pane of one `-L` server
against another (`tmux_socket`), with a scratch HOME so the attache-host it
installs, the cards and the tags are throwaway, and windows that run
`sleep`. It holds that the rail has no session headings; that the chips
list Dev's windows, then Dev's and Daily's together, then all of them;
that dragging an entry reorders the rail while tmux's own list stays
exactly as it was; that the order lands on the cards and comes back after
the TUI quits outright; that the rail's menu offers to resume and to
reopen once a card waits for either, and reopening makes the window with
its tag, title and folder; and that a window's menu offers its waiting
conversation — checked on the menu and never clicked, since a real
`claude` on PATH would start, which is also why `resume_after_tmux_restart`
is off for all of that. Last, with it on, a waiting card is resumed without
a click: the card names an agent attache-host cannot resume, so the "Resumed
0 of 1" its refusal leaves shows the TUI asked, and nothing starts.
Mutation, measured 2026-12-08: not reading the order back from the cards
fails the "came back" case. Build the TUI
and run `host/build-all.sh` first; run it after touching the rail's rows,
`tag_filter.rs`, the drag, or the restore menus:

```sh
(cd tui && cargo build --release) && Tools/TuiRestoreCheck/run.sh
```

**The TUI's own tools have one, and it watches the processes, not the
screen.** `Tools/TuiToolsCheck/run.sh` runs the TUI against a `-L`
server with a scratch HOME and a stand-in tool that prints its pid and
folder. It holds that a tool on this machine is the same process after a
window change, that a tool out of sight is stopped (`ps` state `T`) and
the same process when shown again, that a folder tool keeps one copy per
folder, that a copy still starting is ended rather than paused when its
window is only passed through (yazi paused mid-start timed out waiting
for the terminal and read the answers as keys), that a program that
quits says so and Enter starts a new one, that Add Tool… writes the full
path, and that quitting ends every copy — each of them hearing its
SIGHUP, which a paused one only does if it is continued first. Mutation,
measured 2026-12-08: dropping that SIGCONT fails 2 cases and leaves a
stopped process behind; 2026-12-09: pausing a copy still starting fails
2 cases and leaves it stopped. `TuiRemoteCheck` covers the same tools on
a host: the path looked up there on a click, and that host's copy
paused, not restarted. Run after touching `tui/src/sidebar.rs`:

```sh
(cd tui && cargo build --release) && Tools/TuiToolsCheck/run.sh
```

**New Folder… has one.** `Tools/TuiFolderCheck/run.sh` runs the TUI
against a `-L` server with a scratch HOME, three saved projects and two
stand-in commands. It holds that the rail's and a window's menu offer it,
that it starts from the folder most projects are in and the first command,
that Create makes the folder and a window in it, in front, running the
command and carrying the lit tag, that ↑ ↓ and ▴ ▾ go through the other
places without losing what was typed, that an empty name, a taken one and
a place that is not there are said in the dialog as it was filled in and
make nothing, and that no project is saved. What attache-host refuses, and
that a folder whose window could not be made is taken away again, is
`a_new_folder_…` in `host/tests/step6.rs`. Run after touching
`host/src/folder.rs`, `new_folder_form`, or a dialog's fields:

```sh
(cd host && ./build-all.sh) && (cd tui && cargo build --release) && Tools/TuiFolderCheck/run.sh
```

**The TUI's splitting has one.** `Tools/TuiSplitCheck/run.sh` runs the
TUI against a `-L` server with a scratch HOME and a window running
`sleep`, and holds that `Ctrl-] %` and `Ctrl-] "` make a shell beside
and below the pane in front, in that pane's folder (the session starts
elsewhere, so the session's folder would show), that the window's menu
offers Split, Zoom Pane / Restore Panes and Close Pane…, that `Ctrl-] z`
zooms and gives the panes back, that `Ctrl-] X` asks first, Return
alone keeps the pane and only Close ends it, that asked for from a menu
with the mouse the question has Cancel under the click, so a second click
on the spot loses nothing, and its other button columns away (the owner's
rule, 2026-12-31), and — with two stand-in
Claudes (a bash named `claude` writing a session file under the scratch
HOME) — that their chat pages are side by side, one with the "Zoomed"
banner when zoomed, and both again when restored; and that after a
bigger terminal used last makes the window its size, the TUI takes the
window back when its terminal gains the focus or the window is chosen in
it. Mutation, measured
2026-12-12: dropping the split's `-c '#{pane_current_path}'` fails the
folder case; dropping the `relayout` before the event loop fails the
side-by-side cases (tmux stayed sized from a guessed rail width);
dropping `claim_size` (and the always-sent `switch-client` in `select`)
fails the two take-back cases; not dropping a late Kitty reply in
`outer::Replies` puts `Gi=31` in the composer case;
not telling the dialog of its click (`opened_by_click`) fails the four
click cases and, the question left open, most of what follows; letting the
release after its button through (`Drag::Done`) sends it to the program
under it (2026-12-31).
Splitting into an agent is `attache-host split`, covered by
`host/tests/step10_split.rs`. Run after touching the pane menu, the
split/zoom/close keys or `Action::Split`:

```sh
(cd tui && cargo build --release) && Tools/TuiSplitCheck/run.sh
```

**The TUI's chat draft has one.** `Tools/TuiComposerCheck/run.sh` runs
the TUI against a `-L` server with a scratch HOME and a stand-in Claude,
and drives it with SGR mouse reports and the kitty protocol's Cmd+A
(`ESC[97;9u`, Ghostty's encoding once its own binding is unbound). It holds
that a click puts the draft's cursor where it lands, a double click takes
the word, Cmd+A and Backspace empty the draft, Shift+Left selects, a
message attache-host refused is back in the draft, and
Cmd+A in the window's terminal types nothing into the agent. Mutation,
measured 2026-12-15: dropping the Cmd guard in `input::key` fails the last
case. Run after touching `chat/composer.rs` or the draft's clicks in
`chat/view.rs`:

```sh
(cd tui && cargo build --release) && Tools/TuiComposerCheck/run.sh
```

**The TUI's grid has three, which can run at once.** `Tools/TuiGridCheck/run.sh`
is of the tiles, and runs the TUI against a `-L` server with a scratch HOME, twelve windows tagged Dev and one
tagged Daily: stand-in Claudes (`claude.sh`) that are idle, working or asking
permission, and a plain terminal. It holds that ▦ on a chip opens the grid;
that nine windows are tiles and three are names at the bottom, the one that
asks first; that a click on a tile makes its window tmux's current one, moves
nothing on any tile — one full to its last row included — and what is typed
reaches that agent and no other; that a long answer is read from its
beginning, and from its end while the agent works, the wheel reading on; that
a draft of several rows lies over the text; that a permission is answered on
its tile; that a double click opens a window beside the cards or, in a
narrow terminal, large, that Esc comes back from there and no
Esc reaches a working agent; that a terminal's tile follows its output; that
left alone it starts no process; that a smaller terminal has four tiles; that
a restart in place keeps the grid; and that tmux's windows are where they
were. Mutation, measured 2026-12-30: letting Esc
through to the page on the grid fails the Esc case; not reading a terminal
again when tmux says it had output fails the follow case; giving a tile
without the keyboard the draft's two rows for text fails the full tile's.
`cards.sh` is of a wide terminal, one window open and the rest as cards: that
a click opens one in the middle and moves no card, that what is typed reaches
it alone, that a permission is answered on its card with the middle left as it
was, or by opening a card too low for it, that the wheel stays in its card,
that a terminal is usable in the middle, that narrower the cards go before the
middle does, and — on every frame the TUI drew, not on looks at the screen —
that no frame of a switch has one window's name over another's page. Mutation,
measured 2026-12-31: without `hold_drawing` that fails for leaving a terminal.
`split_cards.py` is of windows split into panes beside those cards: that the
middle has one conversation, on every frame, with a tab for each agent, its
terminal every pane, and that the card is of the agent that asks and opens
it. Run all three after touching
`tui/src/grid.rs`, `chat/tile.rs`, or `select`. With `SNAP=<dir>` run.sh also
checks each heading's picture and keeps the nine tiles as a frame with its
colours, for a look at what no text shows:

```sh
(cd tui && cargo build --release) && Tools/TuiGridCheck/run.sh && Tools/TuiGridCheck/cards.sh && python3 -I Tools/TuiGridCheck/split_cards.py
```

**Switching the model has two.** `Tools/TuiModelCheck/run.sh` runs the TUI
against a `-L` server with a scratch HOME and a stand-in Claude that draws
the `/model` picker as captured from 2.1.358, and logs every key it gets. It
holds that the card opens from the status line, `Ctrl-] e` and a bare
`/model`, waits for the agent's word, asks about a cached conversation and
leaves the agent at its prompt on Esc, reaches a model under "More models",
and that no key saved a default or put an Esc on the idle prompt.
`Tools/ModelSwitchCheck/run.sh` does the switch itself against the real
Claude and agy (one short Haiku message), with both settings files copied
first and put back. **Never probe either agent's `/model` without that
copy**: typed with a name, or ended with Enter, it changes the owner's
default, which happened on 2026-12-27. Run the first after touching
`tui/src/chat/tuner.rs`, both after `host/src/model.rs`, the second also when
a new Claude Code or agy changes its picker:

```sh
(cd host && cargo build --release) && (cd tui && cargo build --release) && Tools/TuiModelCheck/run.sh
(cd host && cargo build) && Tools/ModelSwitchCheck/run.sh
```

**Going back to a conversation has two.** `Tools/TuiResumeCheck/run_check.py`
runs the TUI against `-L` servers with a scratch HOME and a stand-in Claude
that does `/resume <id>` as the real one does. It holds that a bare `/resume`
opens the page's own list and reaches the agent not at all, that a pick is
sent as one `/resume <id>` and nothing else, that a `/resume <id>` typed whole
leaves no "not confirmed yet" on the page, that a conversation open in another
window is gone to, that Claude's own question is shown and answered on the
page, and that a working agent and one with a draft are left alone. That
question was never seen from the real Claude, which asks it only with a
subscription, so the check has it as a panel and as a menu, with either
status. Mutation, measured 2026-12-31: keeping sent commands when the
conversation changes fails the "not confirmed yet" case; reading a menu only
while Claude says it waits fails the question of an idle one.
`Tools/ResumeCheck/run_check.py` does the list and the switch against the real
Claude (a HOME of its own with made-up transcripts and no login, so nothing
reaches a model) and the real agy (one one-word message, its conversation
deleted by id afterwards), and compares our list with Claude's own, row for
row. Run the first after touching `chat/resume_card.rs` or what a page does
when its conversation changes, both after `host/src/resume.rs`, the second
also when a new Claude Code or agy comes out:

```sh
(cd host && ./build-all.sh) && (cd tui && cargo build --release) && Tools/TuiResumeCheck/run_check.py
(cd host && cargo build) && Tools/ResumeCheck/run_check.py
```

**Forking a conversation has two.** `Tools/ForkCheck/run_check.py` has the
real Claude open the copies attache-host writes (a HOME of its own, a made-up
transcript, no login): before a prompt, through a tool step, through an earlier
answer, before the first prompt, a copy of a copy; their names, tags and
effort; and that no message differs by a byte, which is what keeps the prompt
cache. `Tools/TuiForkCheck/run_check.py` does it from the TUI's menus with a
stand-in Claude: where the copy lands in the rail, the words in its draft and
not sent, the way back, and what is not offered while a turn is going. Run
both after touching `host/src/fork.rs`, the first also when a new Claude Code
comes out, the second after the fork menus or `rows::fork_cuts`. The rule for
what is copied can be tried on every transcript of this computer, counts only:
`cargo test --bin attache-host -- --ignored --nocapture local_transcripts`.

```sh
(cd host && ./build-all.sh) && (cd tui && cargo build --release) && Tools/TuiForkCheck/run_check.py
(cd host && cargo build) && Tools/ForkCheck/run_check.py
```

**The TUI's way out on a signal has one.** `Tools/TuiSignalCheck/run.sh`
runs the TUI in a shell that stays when it has gone, as a terminal tab
does, against a `-L` server with a scratch HOME, and sends it SIGTERM and
then SIGHUP. It holds that the TUI quits the way Ctrl-] q does (exit 0,
not 128 + the signal) and that no child is left — above all no control
client, since a server keeps running, socket and all, while one is
attached (issue #56). The TUI must not be exec'd by the pane: a pane that
closes hangs up the TUI's process group, and that SIGHUP ends the children
whatever the TUI did. Mutation, measured 2026-12-09: without `ending.rs`
it exits 143 and 129 every run and leaves the control client in about one
SIGTERM in three. Run after touching `tui/src/ending.rs` or the way out of
`run` in `main.rs`:

```sh
(cd tui && cargo build --release) && Tools/TuiSignalCheck/run.sh
```

**The TUI's remote hosts have one, and it runs the TUI over real ssh.**
`Tools/TuiRemoteCheck/run.sh` starts a loopback sshd with its own keys, a
scratch ssh config named by the `[[host]]` blocks, a scratch HOME for the TUI
and three `-L` tmux servers — the "remote" one, the one the settings'
`tmux_socket` makes "this machine", and one whose pane the TUI runs in, read
with `capture-pane` — plus a host nothing answers for. It holds that the
rail fills (the case `tmux -u` exists for: without it the far side writes
the field separators as `_`), that the TUI finds its own client by the pid
the far side announced, that every host is listed and the unreachable one
says ssh's words, that `Ctrl-] n`/`p` cross hosts, that a host not in front
still follows tmux, that an unknown host key is asked about in the content
half and answering it connects the host, that Add Host appends its block
and keeps the file's comment, that a restart keeps the ssh master and a
quit leaves no client and no ssh process. The TUI under test is known only
by the pid it writes itself: the owner's own attache-tui is the same binary
with the same arguments, and a `pgrep -f` here once restarted and then
killed it (2026-12-05). Build the TUI first; run it after touching
`tui/src/remote.rs`, `hosts.rs`, `tmux.rs`, `control.rs` or `embed.rs`:

```sh
(cd tui && cargo build --release) && Tools/TuiRemoteCheck/run.sh
```

**tmux itself is the oracle for anything protocol-shaped.** Before writing code
against a notification or a command, run it: `tmux -C attach -t '=name'` over a
pipe prints the raw stream, and `tmux list-panes -F '...'` shows exactly what a
format yields. Several of the bugs listed below were found this way and none of
them were guessable from the documentation.

**Test against a throwaway tmux *server*, not a throwaway session, and reach it
with `-L` on every single command.** The user's real sessions have long-running
agents in them, and a session-level mistake is a server-level accident.

```sh
tmux -L attache-test -f /dev/null new-session -d -s probe   # create
tmux -L attache-test list-windows -a                        # inspect
tmux -L attache-test kill-server                            # clean up
```

`-L` on the create, `-L` on every query, `-L` on the cleanup. The flag is what
picks the server; leaving it off any one command sends that command to the
user's.

`-f /dev/null` matters on whichever command *starts* the server, and any
`new-session` starts one when none is running — not only the one labelled
"create". Without it the throwaway server loads the owner's `~/.tmux.conf`,
whose tmux-resurrect restores every saved session into it and starts a fresh
copy of every agent in them. Happened 2026-11-29: a zsh `T="tmux -L x -f
/dev/null"; $T …` does not word-split, so the create failed, a later bare
`tmux -L x new-session` started the server, and ten fresh `claude`/`agy`
processes came up inside it (killed with the server before anyone typed into
them). Put the whole command in a function or a script, never in a variable,
and give `-f /dev/null` to every command, so it does not matter which one
happens to start the server.

A program under test that attaches to the throwaway server — the TUI
above all — is quit, and its pid checked gone, **before** the server is
killed. On 2026-12-03 a test TUI outlived its `-L` server, ran its start
again, found no session and made one with `new-session`; that started the
server with the owner's `~/.tmux.conf`, and tmux-resurrect brought six
Claudes and three Antigravitys up in it, two of them resuming real
conversations. The TUI no longer makes a session on a named server
(`-L`/`-S`) — it says there is none and exits — but the order still holds
for anything else that might.

`TMUX_TMPDIR` is **not** an isolation mechanism and must not be used as one.
Verified on tmux 3.6a: it is honoured only when `-L` is *also* given. On its
own it is silently ignored and every command lands on the default server — so
`TMUX_TMPDIR=/tmp/mine tmux kill-server` destroys the user's server while
reading as though it could not possibly touch it. Since `-L` alone already
isolates, there is no reason to set `TMUX_TMPDIR` at all.

Note what this costs when it goes wrong: an agent editing this repo normally
*runs inside* one of those panes. A command that kills the server kills the
agent's own terminal mid-call, so the tool call never reaches the transcript —
the action is invisible in the very record you would search to find it. Assume
your own log has a hole exactly where the damage is.

## Traps already paid for

Each of these is commented at the site. They are recorded here because every
one of them presents as "the code is obviously correct and yet".

- **tmux answers a control client with reply blocks it never asked for, and the
  `%begin` flags field is the only thing that says so.** `%begin <time> <number>
  <flags>`: flags is 1 when the block is the reply to a command *this* client
  sent — including when it fails, so `%error` carries 1 too — and 0 when it is
  not. Two things produce a 0: the attach handshake, and **every command tmux
  runs on its own behalf, which means one extra block per `select-pane` on a
  machine with `set-hook -g after-select-pane 'run-shell …'` installed.** Popping
  one completion per block therefore hands the next command its predecessor's
  reply, permanently, and the first casualty is the `list-windows` that follows
  `%window-pane-changed`: it receives an empty block, returns early on "no
  windows", and the model is left naming a pane tmux has already moved off. That
  presents as **the keyboard moving out of the pane the user just clicked**,
  about half a second later, with no undo and nothing in the log. Measured on
  tmux 3.6a against an isolated `-L` server, and a hook fired by *another*
  client sends no block here — only the connection that issued the command gets
  the extra one, which is why it looked like clicking was the trigger.

- **tmux drops a trailing `;` from an argument, even one passed as its
  own argv word.** It reads it as the end of a command: measured on 3.6a,
  `set-option @v 'a;'` stored `a`, `'a\;'` stored `a;`, and `a;b` was
  kept whole. So a title, a Files pin or a folder name that ends in `;`
  lost it on its way into tmux. `agents::tmux_arg` (and `tmux_literal`,
  which uses it) escape it; any value handed to tmux as an argument goes
  through one of them.

- **`%client-session-changed` starts with a client name**, not a session id, and
  it is broadcast to every client on the server. Parsing it like
  `%session-changed` points every connection at whichever client moved last.

- **`move-window -t $10 4` is silently wrong.** The target must be
  `session:index`; without the colon tmux reads it as the single token `$104`
  and does nothing at all — no error.

- **`window_layout` is not the layout on screen.** It is the *saved* one, and
  zoom does not change it: after `resize-pane -Z` on a two-pane 80x24 window it
  still reads `...{40x24,0,0,0,39x24,41,0,1}` while `list-panes` puts the zoomed
  pane at 80x24. `window_visible_layout` is what is being displayed, and
  `%layout-change` carries both — `<window-id> <saved> <visible> <flags>`.
  Reading the saved one is the column-count disagreement this codebase exists to
  avoid, at forty columns rather than one. Both are needed and for different
  questions: draw from the visible layout, but take the *pane set* from the saved
  one, because the visible layout of a zoomed window lists a single pane and
  anything that reads "which panes does this window have" from it will tear down
  the others. Selecting a window that was left zoomed sends no `%layout-change`
  at all, so `list-windows` has to ask for both too.

- **Selecting on mouse down destroys the gesture.** Selection sends a tmux
  command, tmux replies, the rail rebuilds, and the view being dragged is gone.
  Select on mouse up. The same applies to a reorder drag: the rail draws an
  insertion line while dragging and sends `move-window` once, on mouse up.
  Committing on every drag step is what the window-tab strip did, and it pulled
  the dragged view out from under the pointer on the first step.

- **`TMUX_TMPDIR` without `-L` is ignored, silently.** It reads as isolation and
  is not. On 2026-07-26 an agent set it, believed it had a private server, ran
  cleanup without `-L`, and destroyed the user's tmux server and every agent
  running in it. Verified afterwards on tmux 3.6a: with the directory present
  and `$TMUX` set, `TMUX_TMPDIR=… tmux ls` lists the *real* sessions, while
  `TMUX_TMPDIR=… tmux -L probe ls` correctly resolves under the custom
  directory. `-L` is what isolates. See "Verifying a change".

- **`move-window` moves the active flag off the window it moves.** `-d` means
  "do not select the newly linked window", and a move is an unlink followed by
  a link — so moving the window that is *currently active* leaves it wherever
  it was asked to go with tmux's active flag handed to something else. Verified
  on tmux 3.6a: with w5 active, `move-window -b -d -s @4 -t t:1` puts w5 at
  index 1 and `window_active` on w1. A drag that moved the selection off the
  row being dragged is what this presents as. `TmuxSessionConnection` sends
  `select-window` afterwards when, and only when, the moved window was the
  active one.

- **`move-window -b` cannot append, and says nothing about it.** Given windows
  at 0-3, `-b -t t:5` does not put the window at 5 — it clamps to the last
  window and inserts before *that*. The end of a session is reachable only by a
  plain move (no `-b`) onto a free index, and a plain move onto an *occupied*
  one fails with `index in use` and a non-zero status. Both measured on tmux
  3.6a against an isolated `-L` server.

- **tmux ≤ 3.5 octal-escapes control-mode reply lines; 3.6 does not.**
  Measured 2026-08-04 against 3.5a and 3.6a with the same command over a pipe:
  `list-windows` answered a literal four-character `\001` on 3.5a where 3.6a
  sent the raw byte — so the `\u{01}` field separators this app asks for never
  match, and the window list of a remote 3.5 server silently stays empty.
  Notifications (`%subscription-changed` included) carry raw bytes on *both*,
  so the decode belongs to reply blocks alone, and it is gated on the probed
  server version (`TmuxVersion.escapesControlModeReplies`), because a decode
  applied to a 3.6 reply would corrupt content that legitimately contains
  backslash-digit runs.

- **`tmux -V` is the binary's version, not the server's — and every gate is
  the server's.** After `brew upgrade tmux` the old server keeps running.
  Measured 2026-10-24 with a 3.5a server on an isolated socket: `-V` said
  3.6a, `display-message -p '#{version}'` said 3.5a. So the probe asks the
  server first and falls back to `-V` only when there is none, and every
  `list-sessions` carries `#{version}` too, because the server can be
  replaced under a running app. Do not reintroduce `-V` as the source of a
  gate.
  **And the binary must equal the server.** Keep three things apart when
  touching this. *tmux's word*: "it is very important to restart tmux
  entirely after upgrading" — nicm, in the tmux 3.6 announcement
  (tmux/tmux#4699), adding that a library tmux uses changed its protocol;
  tmux's FAQ and CHANGES offer no compatibility between versions. *What tmux
  checks*: only `PROTOCOL_VERSION`, which is 8 in both 3.5a and 3.6a (read
  from the source), so tmux's own check missed that change. *This app's
  rule*, derived from both: the version strings must be exactly equal. Do
  not relax it to major.minor because some pair was tested and worked — the
  owner's ruling is that tmux's word decides this, not our tests.
  What a mismatch does, measured 2026-10-24 on isolated sockets, twice
  each: a 3.6a control client attached to a 3.5a server gets no reply, not
  even the handshake, so the rail stays empty with nothing said; a 3.5a
  control client attached to a 3.6a server **makes the server exit, every
  session in it**. One-shot commands work in the first direction and fail
  with `server exited unexpectedly` in the second, the server surviving. So
  `TmuxServer` makes no control connection while `#{version}` and `-V`
  differ, and `HostContext` says which is which and that one fix ends every
  session.

- **alacritty_terminal's pty installs a SIGCHLD handler that can freeze the
  whole TUI, so the TUI makes its own ptys (`tui/src/pty.rs`).** Each
  `alacritty_terminal::tty::new` registers a signal-hook handler that writes
  a byte into a socket pair on every SIGCHLD, for alacritty's event loop to
  read. The TUI reads its ptys with a loop of its own, so nothing read it;
  at 8192 bytes it was full, and the next handler blocked in `send` on the
  thread it had interrupted — `MSG_DONTWAIT` does not prevent that on macOS
  for a stream socket whose sending end is blocking (Frank's experiment,
  2026-12-06; only `O_NONBLOCK` does). It landed on the main thread and the
  TUI froze for good (sampled: `Child::wait` → `_sigtramp` → signal-hook →
  `__sendto`; `Recv-Q 8192`). A handler can stop the main thread anywhere,
  so "the main thread waits on nothing" (`tui/src/offmain.rs`, `~/AGENTS.md`
  §12) would not have prevented it; only having no such handler does — at
  the ordinary rate of child exits the old code would have filled it in
  about four days. Reading the socket down was tried and dropped: alacritty's
  reader also reaps the child, and its `Drop` then sends SIGHUP to a pid
  that may be someone else's by then. `pty::tests::no_sigchld_handler_is_installed`
  fails when alacritty's pty is put back (checked by mutation).
  What filled it in minutes was a second bug: one "page shown" value for the
  whole program, which `sync_chat` set to the front host's pane and the next
  host set back to None on every frame, so each frame killed one
  `agents --watch --pane` and started another whose first line asked for the
  next frame. Any second `[[host]]` was enough. It is per host now
  (`HostChat::shown`). Measured after, on the owner's TUI with a remote host
  connected and a chat page open: 0 new children in 30 s of steady state.
  A restart settles its reaper threads before the exec (`offmain::settle`),
  or their children stay zombies of the new image; `TuiRemoteCheck` asserts
  none are left, and fails with the settle removed.

- **A terminal's late answer to tmux is typed into a pane.** tmux's
  development build (next-3.9) sends every client it attaches a Kitty
  graphics query (`_Gi=31,…,a=q`) and takes the answer only for a few
  seconds; measured against an `-L` server with a pty client, an answer
  3 s late is taken, one 8 s late — or a second one, or one whose ESC came
  600 ms before the rest — arrives in the client's active pane as keys.
  The phone's terminal held its answer for an "inline images?" prompt, so
  confirming it cleared an agent's prompt and left `Gi=31;OK` in it
  (2026-12-12; fixed in the app, which answers a query at once and asks nobody; termlib is left as it was).
  That answer still went through termlib's main-thread callback and was
  late again while a chat page opened on a fresh connection (2026-12-15),
  so the app now answers from the bytes as they arrive, on the relay's
  thread, and drops termlib's own answer (`KittyQueryReplies`, b149).
  The TUI asks the same question itself at start (`outer::probe`, also
  i=31), and an answer read as keys after that put `Gi=31;OK` in a chat
  page's composer: `outer::Replies` drops a Kitty reply whenever it comes.

- **`capture-pane` returns one line per row including blanks.** Painting all of
  them parks the cursor on the bottom row, so a prompt redrawn after SIGWINCH
  lands at the bottom of an empty screen. Trim trailing blanks.

- **Sending `refresh-client -f no-output` *after* `tmux -C attach` permanently
  deadlocks the control client's stdout whenever >8 KB of pane output arrived
  during the handshake.** Disassembled and reproduced on tmux 3.6a (2026-11-01)
  after a busy 17-window session (`Dev`, `$2`) came up with an empty window
  list: `control_write_output` queues pane-output `control_block`s (`cb->size >
  0`) onto `cs->all_blocks` once `evbuffer_get_length >= 8192`. When
  `refresh-client -f no-output` then calls `control_reset_offsets`, tmux frees
  every `control_pane` and zeroes `cs->pending_count` **without calling
  `control_discard_pane` to unlink those blocks from `cs->all_blocks`**. Every
  later reply (`list-windows`, subscriptions) queues behind the orphaned head,
  `control_flush_all_blocks` returns early on `cb->size != 0`, and
  `control_write_callback` sees `pending_count == 0` and disables `EV_WRITE`.
  Reproduced 4/5 runs on an isolated `-L` server under 4 KB/ms output; 0/5 with
  **`tmux -C attach -f no-output -t $N`**, which arms `CLIENT_CONTROL_NOOUTPUT`
  before byte 0 (`attach-session -f` is tmux ≥ 3.2, gated on
  `supportsSubscriptions`).

## Conventions

- **English everywhere** — code, comments, commit messages, UI strings, docs.
  This is not a tool for one language's speakers.

- **Comments explain why, not what.** Most of the comments in this codebase
  exist because the obvious reading of the code is wrong; keep that bar. If a
  comment could be deleted without losing information, delete it.

- **Commit messages carry the reasoning**, especially the parts that took
  measurement to establish. The history is the only place a future reader finds
  out that something was verified rather than assumed.

- **Say what was measured and what was inferred.** "Verified against tmux 3.6a"
  and "should work" are different claims and the difference matters.

## Open work

Open work lives in the [GitHub issues](https://github.com/XueshiQiao/Attache/issues).
TODO.md was migrated there and deleted on 2026-08-04; its full text — including
the record of everything already finished and how it was verified — is in git
history before that date.

## The Android app

It lives in `~/Code/AttacheAndroid`, a separate repository. Its own `AGENTS.md`
has the rules for version numbers, the APK's file name and sending a build to
the device; read that file before building one. Nothing about them is kept here.
