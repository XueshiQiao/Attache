# AGENTS.md

Notes for an agent picking this project up. Read [README.md](README.md) first
for what the app does; this file is about how to work on it without breaking
the things that were expensive to get right.

## The one idea

tmux owns everything. The GUI owns nothing.

Window lists, which window is active, pane layouts, pane sizes, scrollback,
window names — every one of those lives in tmux and arrives as a control mode
notification. The interface renders what it is told and translates clicks into
tmux commands. It never predicts, never caches a value tmux could contradict,
and never applies a change locally before tmux confirms it.

That is what makes `tmux attach` from an ordinary terminal agree with the app,
and it is the invariant to protect. If a feature seems to need locally authored
state, look for the tmux format variable that already holds it. The one
deliberate exception is the set of hidden window ids in
`SessionViewController`, and it is commented as such.

## Layers

**tmux draws the panes.** The content half is one terminal running a plain
`tmux attach` on a pty ghostty owns, so the splitters, every pane and the
cursor are tmux's own drawing — the app supplies a rectangle and nothing else.
The rail beside it is still driven by a control-mode connection, which is what
the app reads session and window lists from and what every click turns into.

The app used to render each pane itself from the `%output` stream, on a grid it
placed against tmux's layout. That half was removed on 2026-07-31 after
measurement settled it: copy mode and `display-popup` put *nothing at all* on
the control-mode stream, so they could not be drawn at any price.
[docs/embed-tmux-evaluation.html](docs/embed-tmux-evaluation.html) is the
evaluation, and `git log` before that date is where the pane renderer lives if
it is ever wanted again.

```
TmuxServer            one connection per tmux session
 └─ TmuxSessionConnection    control mode client + window list for one session
     └─ TmuxControlClient    child process, read loop, command/reply pairing

MainViewController     the two-level rail + the current session's content
 ├─ SessionSidebarView       both levels: sessions, and the windows of any open one
 │   └─ SidebarRows          the heading / window / hidden-count row views
 ├─ SessionModel             one session's state and commands; no view at all
 ├─ EmbeddedSessionViewController   one session's content half
 │   ├─ TitleBandView        28pt drag band over the terminal; draws nothing
 │   ├─ PaneCardsView        a rounded card under each pane (`pane_cards`); layers only
 │   └─ TmuxTerminalView     the surface tmux draws the whole session into
 └─ ToolRailView             the right rail: one tool up, tab icons in the header row
     ├─ ConversationSidebarView   the window's agent conversation
     ├─ GitToolView               lazygit in an app-owned terminal — not in tmux —
     │                            opened on the current window's worktree root
     └─ FilesToolView             the window's folder as a native list; a host's
                                  files listed over its helper, downloaded on request
```

`SessionModel` and the controller beside it are split on one line: the model
holds what the rail reads and the commands anything can send, the controller
holds the window. Anything that has to ask *is the user looking at this* — ⌘V,
⌘Z, split, zoom — belongs to the controller, because a window keeps naming a
first responder while another window has the keyboard.

The rail draws the window level but does not own it: it outlives every session
it displays, so hiding, killing and the hidden-window set live in
`SessionViewController`, and `MainViewController.wireSidebar` routes each click
to the controller of the session the *row* belonged to — never to whichever
session happens to be current when the callback fires. `inSession` makes that
controller if there is not one yet, because the rail lists the windows of every
session it has open and acting on one of them is not conditional on having
looked at it.

Five things in the UI are authored locally and nothing else is: the hidden
window ids in `SessionViewController`, `expandedSessions` in
`SessionSidebarView`, which rail tool is up in `ToolRailView`, the windows
switched back to their terminal (`terminalWindows` in
`EmbeddedSessionViewController`), and the subfolder the Files tool has been
opened into (`browsePath` in `FilesToolView`, reset whenever the window's
folder changes). tmux has no opinion about any of them. The Git tool's lazygit child is the app's own
process on purpose — inside tmux it would appear in every attached client and
outlive the app in their session lists.

**Pane cards are the one appearance setting that writes to tmux.** The gaps
between cards are tmux's own one-cell dividers drawn as blanks
(`pane-border-lines spaces`, a window option every attached client sees), and
each window this app blanks is stamped `@attache_blank_borders` so turning
cards off — even on a later run — hands back exactly those windows. The cards
themselves are derived from `window_visible_layout` and authored nowhere. The
divider is always exactly one cell, so the gap between two side-by-side cards
plus the two text paddings beside it is one character wide, full stop: widening
it means changing the cell width, which the owner has ruled out. Three models
were asked for a way round on 2026-10-24 and found none that keeps tmux drawing
every pane.

**The scheme's colours are reported to tmux, and that is the other appearance
write.** A program in a pane that follows the terminal's background — Claude
Code's `auto` theme — asks with OSC 11 and tmux answers for the terminal: from
the first client on the session in attach order, with a control client counted
as black. So every pane was told "dark" over a light scheme, or whatever
Ghostty.app's theme was while it was attached first. Each connection now sends
`refresh-client -r` (tmux ≥ 3.5) for every pane with the scheme's foreground
and background, which outranks every client. A report changes only what tmux
*answers*, so on a colour change — and whenever new panes are reported, since
a program that asked first was told dark and is never told again otherwise —
the global `window-style` is also read and written straight back: that is the
one command a control client can send that makes tmux tell running programs
(mode 2031) to ask again, and it flags every pane on the server without
changing any value. Not `set-option -gwa window-style ''`, which looks like the
same thing without the read and appends a comma each time. `TmuxPaneColours`
has the measurements.

**The content half is a chat by default, and attache-cli is its only source.**
A window with an agent in it shows `ChatPaneView` over its terminal (⇧⌘\ or
the page's Terminal button switches; the terminal keeps running under it).
Everything about agents comes from attache-cli (`cli/`, protocol in
`cli/README.md`), the same binary the Android app reads through: which pane
runs which agent and what it is doing (`agents --watch`, one per host, in
`HostAgents`), the conversation (`follow`), and what is on the screen
(`agents --watch --pane`). `Attache/Agents/` renders none of that knowledge
itself — when it seems to need some, the knowledge belongs in the CLI, where
the phone gets it too. The app installs the CLI on each host it reads agents
on (`AttacheCliInstaller`, `~/.local/bin/attache-cli`, never over a newer
one), from the builds `cli/build-all.sh` puts in `cli/dist/`, which the
bundle carries as `dist/` — so run that script before building the app.

**Saved projects are attache-cli's too, and they live on the host.** A
project is a folder and the command to start in it, kept in the host's
`~/.config/attache/config.toml` (its `[[project]]` tables) so a window can be
closed and made again from either client. The app does not read them
through `SettingsFile` even on this Mac, on purpose: the folder is a
folder on that machine, and the phone has to read the same list, so only
attache-cli touches them. One `attache.toml` per machine holds everything
a person writes — the owner's rule, 2026-12-09, issue #51 — and every
program that writes it takes `~/.local/state/attache/config.lock`. The app names a project by id and nothing
else — the folder and the command are the person's free text, and only
attache-cli, on the host, hands them to tmux (`project open`). The menus
are built from `HostProjects`, a cache of the last read; nothing about a
project is authored or kept here.

**Window tags live in tmux and on the host, never here.** A tag ("Follow
up", "Daily") marks a window worth coming back to; a window with none is one
that can be closed when it is done. The owner's "session" means an agent
conversation, which is a tmux *window*, so tags are on windows, not on tmux
sessions. Which tags exist (id, name, colour) is attache-cli's, in the
host's `~/.config/attache/config.toml` (`[[tag]]`), so the phone lists the same ones.
Which window carries which is the window's own option `@attache_tags`, tag
ids joined by commas: it goes when the window goes, and only ids are ever
written there, so the app sets it through its control client
(`TagCommands.setWindowTags`) with nothing to quote. The rail reads it by a
window-scoped subscription, and reads the list again when the global
`@attache_tags_rev` changes — attache-cli sets that on every save and
remove, so a change on the phone arrives without anything asking on a
timer. Whoever changes a window's tags also sets the global
`@attache_window_tags_rev`: the app does not need it, the phone does — its
one control client sits in one session, a `@*` subscription covers only
that session's windows, and a global option's subscription fires from any.
`HostTags` is the cache the rail draws from.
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
them. The order is written onto attache-cli's cards (`restore order`,
`rail_order`) after every drag and read back from them (`restore`'s
`order`) when the TUI starts, so it survives the TUI quitting and tmux
restarting. A window made from the rail goes into the current window's
session and carries the lit tags, so it lands in the list being looked
at. This is the one place the "tmux owns everything" rule gives way, on
the owner's word.

**A window's name is its pane's title, by one rule on every client.** The
rail does not show the tmux window name (the owner's rule, 2026-12-04): the
Mac app, the TUI and the phone all name a window by `cli/README.md`'s "A
window's name" — the pane's title when a person renamed it
(`@attache_renamed`, read from tmux), else the agent's `topic`, else its
`label`, else the program running — so one window reads the same
everywhere. What a title *means* (Claude's `✳`, `Claude Code` meaning
"untitled", a shell's `user@host:folder`) is decided in attache-cli and
nowhere else; `WindowName` only orders the answers. Rename is `attache-cli
rename` on the agent's pane, else the active one, and Restore Title gives
it back; Return on an unchanged name renames nothing, because a rename also
stops the agent ever retitling the pane.

**Project icons are chosen by the person, never found.** The picture
beside a window comes from the `[[icon]]` tables of `~/.config/attache/config.toml` on the host
(folder → image, emoji or letters and colour; the deepest folder wins),
read through `attache-cli icons` and written by hand or by an agent
following [docs/project-icons.md](docs/project-icons.md). Neither the
apps nor attache-cli search a repository for an icon — the owner ruled
that out on 2026-12-03: which picture a project gets is theirs to choose.
A folder with no entry gets its repository's initials on a colour worked
out from the name.

**The Files tool's folder is tmux's; its downloads are the disk's.** The
rail's third tool shows the window's folder: its pin when it has one, else
the active pane's `pane_current_path` (`FilesFolder.resolve`). The pin is
the window option `@attache_files_dir`, carried on the existing path
subscription as a third field and set through the control client — a path is
the person's text, so this is the second user of `TmuxCommand.quote` after
renaming, and `Tools/FilesCheck` reads awkward pins back from a real tmux.
A host's folder is read with the helper's `LIST` verb (`RemoteHelperScript`);
a download or an upload is its own `ssh … /bin/sh -c <script> sh <path>`
(`FileTransfer`), never a request on the helper, whose one FIFO channel the
git readers share. Downloads land in the folder the person chose
(`files_download_folder`) as `<folder>/<host name>/<path on the host>`
(`FileMirror`), stamped with the host file's modification time, so each
file's state — on the host only, downloaded, changed on the host, edited
here — is read off the disk and remembered nowhere. Nothing is downloaded
unasked and nothing is listed on a timer: the tool lists when it comes on
screen, when the window or its folder changes, after its own transfers and
on Refresh. Files dropped or pasted into a chat page are saved into the same
folder (`chat_drops_into_files_folder`, on by default) through
`AgentChatModel.dropDestination`, beside and never over a file of the same
name.

**A repository's pull requests and issues are attache-cli's too.** `attache-cli
github` (0.3.24, protocol in `cli/README.md`) lists them for the repository a
window's folder is in and reads one of them, through `gh` on that host with
that host's login — the folder and the login are both the host's, and the
TUI (`tui/src/github.rs`, the first client to show them), the Mac
app and the phone are all to draw the same lines. A client draws rows and
names commands; it does not call GitHub, parse `gh` or keep a token. There is
no watch on purpose: each ask starts a `gh`, so a client asks when the person
opens the list, filters, opens an item or asks again, and never on a timer.

**What survives a restart of tmux is attache-cli's cards, not tmux.**
tmux keeps every option in the server's memory and starts its ids again
with a new server, so a reboot took every window's tags, every renamed
title, the Files pins, the rail's session order — and, because
tmux-resurrect re-runs `claude …` as a new conversation, which
conversation each pane held (2026-12-08, issue #49). attache-cli keeps a
card per pane in `~/.local/state/attache/restore/cards.json` (JSON,
unknown keys kept), refreshed by `agents --watch` with every pane list it
reads; when resurrect writes a save, the watch writes down which line is
which card. After a restart it takes the last save written before the
server's `#{start_time}`, pairs line k with the k-th pane the new server
made (resurrect rebuilds in the save's order; measured: 23 lines,
`%1`…`%23`), checks folder and program, and only then puts the options
back. Conversations are resumed only when asked (`restore resume`), into a
pane whose agent has not had a turn; a card no pane holds any more (closed
before the restart, or not brought back) can be opened again as a new
window, its tags, title and conversation with it (`restore reopen`). The
TUI offers both: "Resume Previous Conversation" on a window's menu, and on
the rail's own menu "Resume Conversations From Before the Restart" and
"Reopen From Before the Restart". Clients still read and write the tmux
options; the cards are the copy that survives. Nothing is configured:
resurrect's files are only read, no hook is installed. `cli/README.md` has
the file format and every rule; `docs/restore-after-restart.html` walks
through the real timeline.

**The privacy guard is attache-cli's too, per host.** It keeps IP
addresses, email addresses, keys and words the owner names out of every
agent's conversation: values become placeholders (`⟦ip:7f3a9c⟧`) before a
model sees them and are put back only when a command runs or a file is
written, on that host (issue #43). The rules, the vault of real values,
the events and the agents' hooks or mod all live on the host and only
attache-cli touches them; the Privacy Guard settings page (`HostGuard`,
`PrivacyGuardPage`) and the chat's placeholder display (`GuardChips`,
`GuardValues`) only name commands. Every view of a conversation — chat
rows, tool steps, docks, the rail — shows the real value on a tint where
the model saw a placeholder, with the placeholder in the tooltip, and
copying copies the value (the owner's choice, 2026-11-16). Values come
from `guard reveal` on the conversation's own host, are held in memory
only, and are never logged. `guard reveal` refuses inside an agent's
environment — so `AttacheCliLink` starts attache-cli without those
variables, in case the app itself was started from an agent's shell. A
new label that can carry agent text goes through `ChatRowViews.guarded`
(or `GuardChips.bind`), or it shows the bare placeholder. And since the
app now draws real values, an agent's screenshot of a chat page carries
them into that agent's conversation: check before taking one.

**No key reaches an agent on the strength of what this app was shown.** Every
key and message goes through `attache-cli input`, which names the screen it is
for (`--if approval:<fp>`, `--if panel[:<fp>]`, `--if working`) and reads the
screen again holding the pane before pressing anything. A key in the wrong
place can cost the session its prompt cache — an Esc on the idle prompt is
half of the two that open Claude's rewind menu, a Tab turns thinking on or
off, a message pasted into a picker ends with an Enter that chooses — and the
owner ruled every path to that a severe bug. Do not add a `send-keys` to an
agent pane anywhere else.

**The app can be on the tailnet by itself, and ssh reaches that through a
ProxyCommand.** For a Mac with no Tailscale of its own, `EmbeddedTailscale`
runs a tsnet node in the app (TailscaleKit, the official Swift package, from
the `Vendor/libtailscale` submodule) when Settings → Tailscale is on. A host
whose `[[host]]` block says `tailscale = true` gets
`-o ProxyCommand=attache-ts-proxy <socket> %h %p` on its ssh command lines
— never in `~/.ssh/config` — and that helper hands the connection to the
node through `TailscaleBridge`'s Unix socket. The node is not ephemeral (an
ephemeral one lost its login within minutes), the auth key is used once and
kept nowhere, and the bridge hedges a dial that hangs, which the first one
after the node comes up did on the real tailnet.
[docs/embedded-tailscale.md](docs/embedded-tailscale.md) has the design and
every measurement, including why `SSLKEYLOGFILE` costs a re-exec.

`Attache/Tmux/`, `Attache/Agents/` and `Attache/Files/` have no AppKit imports and should stay
that way. `Attache/UI/` is the only place that touches views.

## Rules that are not style preferences

**Target tmux by id, never by name.** `$10`, `@25`, `%42`. Names are arbitrary
user text interpolated into a command line; ids match `[$@%]\d+` and cannot
carry a quote, a space, or a newline. This removes command injection as a
category rather than escaping around it. `TmuxCommand.quote` exists for the one
place real text has to be sent — renaming — and nothing else should need it.

**Every preference goes in `SettingsFile`, never in `UserDefaults`.** The store
is `~/.config/attache.toml`: a file the person who owns these settings can
read, edit, diff, put in a dotfiles repository and restore by hand. Reaching for
`UserDefaults` for "just this one flag" puts a setting somewhere they cannot see
and cannot get back — which is exactly how the settings were lost that prompted
the move. The app's plist still exists and holds one thing: the window frames
AppKit writes through `setFrameAutosaveName`, which are not ours and have no
supported redirect.

**No web view, anywhere, for anything.** No `WKWebView`, no `import WebKit`,
no Android `WebView`, not as a renderer for one widget and not "only as a
drawing engine with JavaScript off". The owner ruled this on 2026-11-15 and
put it this way: the chat page is exactly the kind of view a web view suits,
and it was built natively on purpose — so a web view will not come in through
the side door for a diagram, a table, a preview or anything else. A feature
that can only be had with one is a feature this app does not have. What
prompted the ruling is the worked example: Mermaid diagrams were first drawn
by loading attache-cli's SVG into a web view, because AppKit's `NSImage`
ignores the SVG's `<style>` element; that was thrown out and attache-cli
draws the PNG itself. When native drawing cannot show something, move the
rendering to attache-cli and ship pixels, or leave the content as text. The
same rule holds in the Android app.

**Nothing long-running starts processes on a timer; it waits to be told.**
The owner ruled this on 2026-11-23: a loop that asks again and again whether
anything changed is not acceptable, however slow its period. On macOS every
fork and every exec advances the kernel's boot-wide 32-bit pidversion
counter, and when it passes 2^31 launchd refuses every new process its
service lookups ("Sandbox restriction") until a reboot — which happened on
2026-11-20 after 46 days up, with `agents --watch` running `ps`, `list-panes`
and `capture-pane` every 0.5 s for each of 21 chat pages. `cli/src/watch.rs`
is the pattern: kqueue on the pane's tty, `/dev`, the processes and the
agents' own files, and tmux asked only after one of them spoke. A safety-net
pass may run, once a minute, and must say why it exists. Measure a change
here by counting the processes a quiet watch starts in a minute (kqueue
`NOTE_FORK` on it is exact); the answer is zero.

**The TUI must show and refresh usage with no Mac app at all** (the owner's
requirement, 2026-11-30). It is a client of its own, not a viewer of the
Mac app's work: it refreshes through AIUsageKit's Rust crate itself, in its
own process, and nothing it says
about usage may read as if the Mac app were needed. It installs
attache-cli itself, on this machine and on every host (`tui/src/install.rs`).

**The phone's usage needs a program in the Mac's desktop login, and the TUI
is one.** attache-cli on the phone's SSH channel cannot read the keychain, so
it asks over `~/.local/state/attache/desktop.sock` for a refresh
(`usage.refresh`; the numbers travel through AIUsageKit's cache). The Mac
app's `DesktopCallServer` and the TUI's `tui/src/desktop.rs` answer the same
protocol; whichever is there first listens, the others leave the socket
alone, and a TUI tries again each time its terminal gains the focus, so the
next one looked at takes over when the listener quits. A TUI started over
SSH never listens. The owner moved the lead to the TUI on 2026-12-06.

Usage refreshing is the one stated exception, because nothing tells anyone
the numbers moved: they move only by asking the providers. Every program
that shows usage takes its share (AIUsageKit's design — whoever asks first
refreshes the shared cache for all), at most every five minutes and only
while someone is looking: the TUI asks once at start, then only while its
terminal has the focus (`tui/src/aiusage.rs`; decided 2026-11-30,
XueshiQiao/Attache#45). A young cache means the ask starts no process at all.
The TUI's `Cargo.toml` and the Mac app's `project.yml` pin the same AIUsageKit
revision, so the two write the shared cache with the same code: move them
together.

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
Claude's `auto` theme "dark" wherever the app is not showing that session.
The app's own control clients are safe only because they report the real
colours with `refresh-client -r`.

**Anything destructive needs a confirmation and separate wording.** Hiding a
window takes its row out of the rail and sends tmux nothing; killing is a
different menu item, worded as what it is, and asks first. A window may have an
agent mid-run; there is no undo. `closingTabKillsWindow` decides which of the
two comes first in the menu — it never removes either, because a preference
that silently deletes a capability is worse than one that reorders a menu.

## Building and running

```sh
xcodegen generate            # after a fresh clone, or any change to project.yml or Scripts/
xcodebuild -project Attache.xcodeproj -scheme Attache -configuration Debug \
  -destination 'platform=macOS,arch=arm64' -derivedDataPath /tmp/dd \
  CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO build

/tmp/dd/Build/Products/Debug/Attaché.app/Contents/MacOS/Attache
```

Run the binary directly rather than `open`-ing the bundle: stdout stays
attached, which is where the throughput report and any `NSLog` land.

**The terminal version is called the TUI, and its binary is `attache-tui`.**
Say "the TUI" for it, never "the terminal version" or plain `attache`
(the owner's naming, 2026-11-30). It is a client of its own — its own crate
(`tui/`), binary and process — beside the Mac app and the phone, and like
them it reads the host through attache-cli, which it starts by full path as
child processes; it links none of attache-cli's code.

**The TUI is put in front of the owner with
`tui/reload.sh`, not by asking them to restart it.** It builds and makes
every running attache-tui of that build exec the new binary in its own tab
(SIGUSR1; see `tui/README.md`), and prints, per pid, that it is on the new
build — that line is the "restarted" this file's global rule asks for. The
owner asked for this on 2026-11-29: quitting, retyping the command and
closing a tab behind a confirmation, after every change, was the cost.

**`attache-web` puts the TUI in a browser, and it is only a byte carrier.**
Its own crate (`web/`, see `web/README.md`): one `attache-tui` per browser
tab on a pty, the pty's bytes carried over a WebSocket to xterm.js and back,
with the terminal size as the one message beside them. It must never grow an
interface of its own — the page is a terminal and nothing else, so the rule
against web views is kept in spirit as well as letter, and every feature
arrives by being in the TUI. It listens on 127.0.0.1 only, behind a Host
check, an Origin check and a token; reaching it from elsewhere is `ssh -L`'s
job, not a TLS listener's.

**The app is `Attaché`; everything you type at it is `Attache`.** The accent is
on the product only — `Attaché.app`, `CFBundleName`, the menu bar, Finder. The
repository, the source folder, the target, the scheme, the bundle identifier
(`me.xueshi.attache`) and the executable inside the bundle are all plain ASCII,
so `pgrep`, `pkill -f`, `osascript … process "Attache"` and every path in a
build command work without an encoding to think about. Both spellings are
correct and they are not interchangeable: `process "Attaché"` finds nothing,
and `Attache.app` does not exist.

The accent on `PRODUCT_NAME` is load-bearing and looks like it is not.
`CFBundleName` is what AppKit draws as the bold app-menu title, and under
`GENERATE_INFOPLIST_FILE` it is always `$(PRODUCT_NAME)` — there is no
`INFOPLIST_KEY_CFBundleName`. Setting `CFBundleDisplayName` instead does not
move it: measured on macOS 26, the title stayed `Attache` above Hide and Quit
items reading `Attaché`, because `AppDelegate` builds the menu by hand with no
nib and spells those out. `EXECUTABLE_NAME` is what keeps the binary ASCII
underneath.

The app sandbox must stay off (`ENABLE_APP_SANDBOX = NO`). A sandboxed process
can neither spawn tmux nor reach its socket under `/private/tmp/tmux-<uid>/`.

`libghostty-spm` is a submodule pinned to a known-good commit. After cloning:
`git submodule update --init --recursive`.

`Vendor/libtailscale` is the other submodule, and the app links what
`Scripts/build-tailscalekit.sh` builds from it into `Vendor/TailscaleKit/`
(gitignored): run that script before the first build, like
`cli/build-all.sh`. It needs Go (`brew install go`), builds both
architectures for macOS 14 — upstream's own `make macos` builds neither —
and does nothing when the submodule and the script are unchanged.

**`project.yml` is the project; `Attache.xcodeproj` is a build artifact.**
It is gitignored and [XcodeGen](https://github.com/yonaskolb/XcodeGen)
(`brew install xcodegen`) regenerates it. Change a build setting in `project.yml`
and regenerate — a change made in Xcode's build-settings editor lasts until the
next `xcodegen generate` and then vanishes, with no sign it was ever there.

`Scripts/normalize-libghostty.sh` needs a regenerate too: XcodeGen copies its
contents into the build phase, so an edited or freshly pulled script does
nothing until the project is rebuilt from `project.yml`.

Two things in `project.yml` are load-bearing and fail at *launch* rather than at
build, so a green build does not tell you they are still right:

- `ENABLE_APP_SANDBOX: NO`. `Attache/Entitlement.entitlements` is an empty
  `<dict/>`, so this setting is the only thing keeping the sandbox off.
- `SWIFT_ACTIVE_COMPILATION_CONDITIONS: "DEBUG $(inherited)"` on the Debug
  config. Without it `Attache/Debug/` and every `#if DEBUG` path compiles away
  silently and the inspector is simply not there.

`Attache/` is listed as a `syncedFolder`, Xcode 16's synchronized group: the
directory is the target member, so a new file compiles without editing
`project.yml`. Do not turn it into a file list.

## Verifying a change

Reading the code is not verification. Four things actually work:

**The layout parser has a cross-check against a live server.** It walks every
window tmux currently has and compares parsed geometry against `list-panes`.
Run it after touching `TmuxLayout.swift`:

```sh
swiftc -O -o /tmp/layoutcheck Attache/Tmux/TmuxLayout.swift Tools/LayoutCheck/main.swift
/tmp/layoutcheck
```

**`TerminalReply` has one too, and it is the file with the worst record in the
project.** It decides which bytes never reach the user's pane, so a false
positive there is a keystroke the app silently ate. Three defects shipped from
it in a single day — a cursor-position report that is byte-identical to
Shift-F3, a mouse filter that also swallowed the scroll wheel, and a digit run
that overflowed and killed the process. Every one would have been caught by a
case in this table. Run it after touching `TerminalReply.swift`, and add the
case *before* the fix:

```sh
swiftc -O -o /tmp/replycheck Attache/Tmux/TerminalReply.swift Tools/ReplyCheck/main.swift
/tmp/replycheck
```

The half that matters is `keystrokes`. A reply that leaks is a cosmetic
nuisance; a key that vanishes is the failure the file exists to prevent.

**`TmuxScreenReplay` has one, and it is the only part of a repaint that can be
checked without a screen.** It turns a `capture-pane` reply into the bytes a
surface is fed, so every defect in it is an off-by-one or a missing sequence —
a cursor row counted from zero on one side and one on the other, an erase that
should not have gone out, a separator that puts a blank line in the scrollback.
Run it after touching `TmuxScreenReplay.swift`:

```sh
swiftc -O -o /tmp/screenreplaycheck Attache/Tmux/TmuxPaneSnapshot.swift \
  Attache/Tmux/TmuxScreenReplay.swift Tools/ScreenReplayCheck/main.swift
/tmp/screenreplaycheck
```

What it cannot tell you is what libghostty then *does* with those bytes. That
needs the running app and someone looking at it.

**`TmuxRenameString` has one, and its important half is the list of streams it
must *not* touch.** It decides what never reaches a pane's surface — the same
power `TerminalReply` has over keystrokes, and the same way to fail. A sequence
that leaks is cosmetic; a byte of real output that gets eaten is silent and
unrecoverable. Run it after touching `TmuxRenameString.swift`, and put the
stream in `passthrough` before touching anything:

```sh
swiftc -O -o /tmp/renamestringcheck Attache/Tmux/TmuxRenameString.swift \
  Tools/RenameStringCheck/main.swift
/tmp/renamestringcheck
```

It splits every case at every byte boundary and again one byte per chunk,
because tmux cuts `%output` wherever its own buffer ends — including between the
`ESC` and the `k`.

**`TmuxTransport` has one, and it executes the quoting instead of eyeballing
it.** A remote command crosses two shells — ssh joins its command words with
spaces and hands the string to the remote login shell, and the embedded
terminal's `command` goes through a local `/bin/sh -c` first — and a session id
is `$N`, which every unquoted layer expands to nothing. The check renders each
command and runs it through a real `/bin/sh` with an `ssh` stand-in that does
what OpenSSH documents, comparing the argv that falls out the far end
byte-for-byte. `HostConfig` validation, `TmuxVersion` parsing and the
version-probe script, and the `list-sessions` parse ride along. Run it after
touching `TmuxTransport.swift`, `HostConfig.swift`, `TmuxVersion.swift` or
`TmuxSessionListing.swift`:

```sh
swiftc -O -o /tmp/transportcheck Attache/Tmux/TmuxSocket.swift \
  Attache/Tmux/TmuxTransport.swift Attache/Tmux/HostConfig.swift \
  Attache/Tmux/TmuxVersion.swift Attache/Tmux/TmuxSessionListing.swift \
  Tools/TransportCheck/main.swift
/tmp/transportcheck
```

**The `[[host]]` writer in `SettingsFile` has one, and what it protects is
the user's own config file.** `saveHostBlock`/`removeHostBlock` edit blocks
in a file the owner hand-edits and keeps in dotfiles, so the failure mode is
data loss that reads as formatting: a comment eaten, an unknown key
re-encoded (`retries = 3` coming back as a string), an inline `# note`
dropped from an edited line, or a deleted file resurrected from the cache or
from the TmuxGUI-era legacy file. Every case asserts the file's exact bytes.
Run it after touching the host-block code in `SettingsFile.swift`:

```sh
swiftc -O -o /tmp/hostblockscheck Attache/Tmux/TmuxLog.swift \
  Attache/Settings/QuickAction.swift Attache/Settings/SettingsFile.swift \
  Tools/HostBlocksCheck/main.swift
/tmp/hostblockscheck
```

**`PromptCacheEstimator` has one, and what it guards is a dollar figure the
user acts on.** The rail's cache chip estimates whether a session's prompt
cache is still warm and what resuming costs — from transcript tails, because
Anthropic provides no API for it. The rules are the measured pitfalls of
`~/dotfiles/notes/claude-code-prompt-cache.md`: the lifetime runs from the
*request*, multi-record replies group by `requestId`, sidechain and
`<synthetic>` records never speak for the main thread, cold costs are a
range because the next tier is unknowable. The money cases are pinned to a
real outage measured at +$8.10~$13.39, and the whole estimator was verified
byte-identical against the reference python tool on a frozen real
transcript. Prices are ported from `~/dotfiles/scripts/claude_cache_pricing.py`
— a price change lands there first and must be carried into
`PromptCachePricing` by hand. Run it after touching `PromptCache.swift`:

```sh
swiftc -O -o /tmp/promptcachecheck Attache/Status/PromptCache.swift \
  Tools/PromptCacheCheck/main.swift
/tmp/promptcachecheck
```

**The remote helper has one, and it runs the real script against the real
parser.** `RemoteHelperScript` is the stateless `sh` loop every remote feature
reads through; `RemoteHelper` is the frame parser that trusts nothing it did
not length-prefix. The check bootstraps the exact shipped script through a
local `/bin/sh` — sh is sh, ssh is only the pipe — and drives it with the
exact shipped client, including the byte-exactness cases a spliced transcript
or a wrong `git status` would come from.

It also owns the **failed-launch** case, which is not about framing at all: it
drives twenty `start()`/`stop()` cycles against an executable that does not
exist and counts this process's open descriptors on both sides. That is the
one path with no EOF in it — see the trap below — so it is the one path a
self-clearing reader cannot repair, and descriptors are the unit it fails in.
Confirm it still bites by putting the readers back before `run()`: measured
2026-08-23, 160 descriptors held after 20 attempts, 8 per attempt.

Run it after touching either file:

```sh
swiftc -O -o /tmp/helpercheck Attache/Tmux/TmuxLog.swift \
  Attache/Tmux/PipeRead.swift \
  Attache/Remote/RemoteHelperScript.swift Attache/Remote/RemoteHelper.swift \
  Attache/Remote/PosixChecksum.swift Attache/Status/GitStatus.swift \
  Tools/HelperCheck/main.swift
/tmp/helpercheck
```

**`ChromeTheme` has one, and it runs against all 485 schemes rather than a
fixture.** The chrome's colours are derived from whichever scheme the user
picked, so a rule that looks right on the two an agent has open can be wrong on
a hundred others — and wrong in a way nobody reports, because text that is
merely hard to read reads as a theme, not as a bug. That is how the rail's depth
stayed broken: `blend(background, toward: .black, by: 0.22)` scales the step by
how bright the background already is, so it removed 5 of 255 levels on a dark
scheme and 53 on a light one. Measured 2026-08-25 from a screenshot, the light
rail sampled (186,187,188) with the row numbers at 1.5:1 on it, against
9.9 / 6.8 / 4.6 for the same three roles on the dark scheme.

Five properties are under test and none can be stated about a single scheme,
or at a single setting: the rail is never lighter than the panes (the "flip
when there is no room" variant reverses it on 56 dark schemes), the step is the
same L* everywhere it fits, the three text roles stay ordered and stay
distinguishable from the rail across the whole of both opacity sliders, the
primary role gets everything the ink can give it, and the selected row's own
label clears 3:1 on the accent it sits on.

**The text cases are measured on the composited rail, not on the paint.** That
distinction is the whole of one defect: the rail is two translucent coats over
a wallpaper, so at the shipped 55% / 10% a dark scheme's rail arrives at
(103,105,108) over a bright desktop, and a tertiary tone solved against the
paint colour (10,11,13) landed on (104,105,107) — **1.01:1, drawn in the colour
of the thing it was drawn on**, with the row numbers simply absent. The
wallpaper is unknowable, so the derivation solves against the worst backdrop
for the ink it carries and fails toward "brighter than strictly needed" on a
friendly desktop.

Two of the cases look redundant and are the opposite. Each floor is capped by
the role above it, so a broken primary drags its own cap down and every other
case passes on text nobody can read — that is why the primary has a case of its
own. And the floors taper with the ceiling, so out across the sliders the
assertion is "the derivation spent everything the ink had", not a fixed ratio:
at 20% opacity over a white desktop pure white manages 1.9:1 on a dark scheme's
rail, and demanding more would be demanding the impossible.

It links the package products a normal build already made, because reading the
real catalog is the point:

```sh
swiftc -O -o /tmp/chromethemecheck -I /tmp/dd/Build/Products/Debug \
  -Xcc -I -Xcc /tmp/dd/Build/Products/Debug/include \
  Attache/Settings/ChromeTheme.swift Tools/ChromeThemeCheck/main.swift \
  /tmp/dd/Build/Products/Debug/{GhosttyTheme,GhosttyTerminal,GhosttyKit,MSDisplayLink}.o \
  /tmp/dd/Build/Products/Debug/libghostty.a
/tmp/chromethemecheck
```

Confirm it still bites the way `PipeReadCheck` is confirmed — by mutation, not
by reading it. Measured 2026-08-25, one per rule: solving the text against
`railBackground` instead of the composite fails **2524**, dropping the primary
role's floor fails **1606**, putting the old `blend(background, toward: .black,
by: 0.22)` back fails **483**, and restoring the old `onAccentSplit` of 0.45
fails **61**. Inverting the appearance test in `systemInk(on:drawnOn:)` fails
only **4**, and that is the finding rather than a weak case: since the floors
are solved on the composite they walk a wrong-way tone out the other side, so
that choice buys the system's own calibration rather than legibility.
Unmutated it is `485 schemes (398 dark, 87 light), all pass`, exit 0.

**`TmuxPaneColours` has one, and it runs a program in a pane that asks.**
The report crosses tmux's command parser (which makes `\033` an ESC only inside
double quotes) and then its OSC 10/11 parser, and a command that parses to
nothing is answered with no error while the pane goes on hearing black. So the
check starts an isolated `-L attache-panecolours-check` server (tmux ≥ 3.5),
attaches a control client over a pipe, and compares the bytes a probe is
answered with — including a program that asked before its report landed, one
already running that hears light and then the flip to dark, and that a global
`window-style` full of spaces, `#` and braces comes back byte for byte.
Mutation, measured 2026-10-24: single-quoting the report fails 5 cases,
replacing the write-back with a no-op fails 2.

```sh
swiftc -O -o /tmp/panecolourscheck Attache/Tmux/TmuxCommand.swift \
  Attache/Tmux/TmuxPaneColours.swift Attache/Tmux/TmuxVersion.swift \
  Attache/Tmux/TmuxSocket.swift Tools/PaneColoursCheck/main.swift
/tmp/panecolourscheck
```

**`TerminalLinkTarget` has one, and it decides what a click opens on the user's
machine.** libghostty matches the link and draws the underline; this turns the
matched string into a file, a directory, a URL or nothing. The two directions
fail differently — refusing a real path is a click that does nothing, while
accepting the wrong string hands a run of screen text to the system opener,
which is why schemes are an allow-list rather than "anything with a colon".
The file system is injected, so every case runs with no disk and no screen:

```sh
swiftc -O -o /tmp/linktargetcheck Attache/UI/TerminalLinkTarget.swift \
  Tools/LinkTargetCheck/main.swift
/tmp/linktargetcheck
```

**`AutoLink` has one, and its table is the TUI's.** A chat page underlines
web addresses and absolute paths an agent wrote as plain text or inline code,
by the same rules in `Attache/UI/AutoLink.swift` and
`tui/src/chat/autolink.rs`. The cases live once, in the Rust file's `CASES`,
and this check reads them from there, so both clients are held to one table
(`cargo test autolink` is the other half). Most cases are things that must
*not* become links — `/compact`, `and/or`, `45 帧 / 1.50 秒` — because a
false link is an underline in every reply that mentions it. Mutation,
measured 2026-12-05: letting `/tmp` count as a path fails 3 cases; letting an
address run over non-ASCII fails 2. Run from the repository root:

```sh
swiftc -O -o /tmp/autolinkcheck Attache/UI/AutoLink.swift \
  Tools/AutoLinkCheck/main.swift
/tmp/autolinkcheck
```

**`GhosttyTerminfo` has one, and what it decides is whether a pane comes up at
all.** libghostty tells the child it is `xterm-ghostty` and points `TERMINFO`
at whatever `GHOSTTY_RESOURCES_DIR` names — which is now this app's own
bundle, and used to be an inherited path inside *Ghostty.app*. Two rules are
under test and they fail differently. Pinning `xterm-256color` when the entry
was really there costs a few terminal capabilities; *not* pinning it when the
entry is gone is a blank content half with no explanation anywhere. And the
variable, once taken over, must name something inside this bundle or nothing
at all — a branch that lets the inherited value stand reinstates the whole
dependency on another application. The file system and the environment are both
injected, so those cases run with no disk and no variables of their own —
including the ones that model a `setenv` that quietly fails.

Its last part is the exception and touches the real disk on purpose. The
compiled entries in `Resources/terminfo` are **committed, not built**, so
editing the source without recompiling would change nothing at runtime and no
fixture could notice; that part runs `tic` on the source and compares byte for
byte against what is committed. It therefore has to be run **from the
repository root** (or given the root as `argv[1]`):

```sh
swiftc -O -o /tmp/terminfocheck Attache/UI/GhosttyTerminfo.swift \
  Tools/TerminfoCheck/main.swift
/tmp/terminfocheck
```

**What attache-cli prints has a check on the app's side too.** The CLI's own
`cargo test` runs the screen readers and the guarded `input` against a real
`-L` server (`cli/tests/step5.rs`); this one reads its lines the way the app
does and holds the rules the app applies before asking — Enter on a panel
only with the panel's fingerprint, Esc only to stop a turn, a sent message
confirmed only by a prompt after the row it was sent after. Run it after
touching `Attache/Agents/`:

```sh
swiftc -O -o /tmp/attachecliccheck Attache/Agents/AttacheCliProtocol.swift \
  Attache/Agents/AgentChatModel.swift Attache/Agents/AttacheCliLink.swift \
  Attache/Agents/HostAgents.swift Attache/Agents/AttacheCliInstaller.swift \
  Attache/Agents/Projects.swift Attache/Agents/Tags.swift \
  Attache/Agents/MermaidCommand.swift \
  Attache/Agents/PrivacyGuard.swift Attache/Agents/WindowName.swift \
  Attache/Tmux/TmuxTransport.swift Attache/Tmux/TmuxSocket.swift \
  Attache/Tmux/PipeRead.swift Tools/AttacheCliCheck/main.swift
/tmp/attachecliccheck
```

**`restore` has one, and it reboots a tmux server of its own.**
`cli/tests/step8_restore.rs` starts an `-L` server with fake agents (bash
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
the trailing-`;` escape. Run after touching `cli/src/restore.rs`, the
pane list in `host.rs`, or the recorder in `watch.rs`:

```sh
(cd cli && cargo test --test step8_restore)
```

**The TUI's rail without sessions has one, and it drives the real TUI.**
`Tools/TuiRestoreCheck/run.sh` runs the TUI in a pane of one `-L` server
against another (`tmux_socket`), with a scratch HOME so the attache-cli it
installs, the cards and the tags are throwaway, and windows that run
`sleep`. It holds that the rail has no session headings; that the chips
list Dev's windows, then Dev's and Daily's together, then all of them;
that dragging an entry reorders the rail while tmux's own list stays
exactly as it was; that the order lands on the cards and comes back after
the TUI quits outright; that the rail's menu offers to resume and to
reopen once a card waits for either, and reopening makes the window with
its tag, title and folder; and that a window's menu offers its waiting
conversation — checked on the menu and never clicked, since a real
`claude` on PATH would start. Mutation, measured 2026-12-08: not reading
the order back from the cards fails the "came back" case. Build the TUI
and run `cli/build-all.sh` first; run it after touching the rail's rows,
`tag_filter.rs`, the drag, or the restore menus:

```sh
(cd tui && cargo build --release) && Tools/TuiRestoreCheck/run.sh
```

**The TUI's own tools have one, and it watches the processes, not the
screen.** `Tools/TuiToolsCheck/run.sh` runs the TUI against a `-L` server
with a scratch HOME and a stand-in tool that prints its pid and folder.
It holds that a tool on this machine is the same process after a window
change, that a tool out of sight is stopped (`ps` state `T`) and the same
process when shown again, that a folder tool keeps one copy per folder,
that a program that quits says so and Enter starts a new one, that Add
Tool… writes the full path, and that quitting ends every copy — each of
them hearing its SIGHUP, which a paused one only does if it is continued
first. Mutation, measured 2026-12-08: dropping that SIGCONT fails 2 cases
and leaves a stopped process behind. `TuiRemoteCheck` covers the same
tools on a host: the path looked up there on a click, and that host's
copy paused, not restarted. Run after touching `tui/src/sidebar.rs`:

```sh
(cd tui && cargo build --release) && Tools/TuiToolsCheck/run.sh
```

**The embedded Tailscale node has one, and it runs the app's own files against
a tailnet that exists only on this Mac.** `Tools/TailscaleCheck/run.sh`
compiles `EmbeddedTailscale` and `TailscaleBridge` as they ship, with
`attache-ts-proxy` beside them, and drives real `/usr/bin/ssh` through them
against libtailscale's `tstestcontrol` (control, DERP and STUN on 127.0.0.1,
no auth key), a stand-in host node and a throwaway loopback sshd with its own
keys — nothing on the real tailnet, nothing in `~/.ssh`. Run it after
touching `Attache/Tailscale/` or `TailscaleProxy/`. `--real` runs the same
checks on the owner's tailnet with a saved test identity, and is the only
way to see the first-dial hang and the `SSLKEYLOGFILE` case, because the
local control has neither TLS nor a cached netmap. Each rebuild of its
unsigned binaries makes macOS ask about incoming connections again; Deny is
fine.

```sh
Tools/TailscaleCheck/run.sh
```

**A new host's first connection has one, and it runs real ssh into a sshd
that has never seen this Mac.** `HostSetup` reads ssh's own words for the
three things a first connection stops at — an unknown host key, a changed
one, a key the machine does not accept yet — and clears each with one
action (trust the fingerprint, make a key, add it with a password or a line
to paste); `HostSetupPanel` puts that step under Test Connection and on a
host that is down for one of them. A changed key is never offered as a
trust. `run.sh` uses a throwaway loopback sshd with its own keys and a
scratch ssh config, so nothing in `~/.ssh` is read or written; `remote.sh
<other Mac>` runs the same steps from a second Mac over the real path, through
the Attaché running there and its embedded Tailscale, with scratch files on
that side too. Neither can type the real account password, so the password
route is proved only as far as ssh asking `SSH_ASKPASS` and the wrong
password coming back as a sentence. Run after touching `HostSetup`:

```sh
Tools/HostSetupCheck/run.sh
Tools/HostSetupCheck/remote.sh <ssh name of another Mac>   # optional
```

**The Files tool has one, and it moves real bytes through real ssh.**
`Tools/FilesCheck/run.sh` compiles the Files model (`Attache/Files/`) with
the shipped helper, transport and `TmuxCommand`, and runs them against a temp
directory, a throwaway loopback sshd with its own host key and a scratch ssh
config (nothing in `~/.ssh` is read or written), and a throwaway `-L` tmux
server started with `-f /dev/null`. It holds that `LIST` agrees with the file
system name for name, kind for kind, size and time — over `/bin/sh` and over
ssh — for names with spaces, both quotes, a newline, a tab, non-ASCII, a
leading dash, a literal `*`, dotfiles, every kind of link and a fifo, and for
6,000 long names that overflow one `stat`'s argument list; that the reader
refuses a frame that disagrees with itself; that the mirror's layout cannot
climb out of the download folder; that uploads and downloads are byte-exact
for every byte value and 3 MiB of noise through awkward names, locally, over
ssh, and behind a login shell that prints a banner; that a copy carries the
host's time and reads back in each of the four states; that an upload never
replaces unasked, keeps the mode when it does, and leaves no temporary file;
that a chat drop lands beside, not over; and that every awkward pin —
`#{…}`, `$HOME`, `~`, quotes, a trailing `;` — reads back from tmux as given.
Two measurements are in it: one `stat` per name took over 60 s for 6,000
names, which timed out and took the shared helper channel down (hence
`xargs -0`), and filtering the glob list with `set -- "$@" "$f"` never
finished at all (quadratic; hence one glob at a time). Mutation, measured
2026-12-02: quoting the pin with bare single quotes fails 1 case; keeping
what precedes the download marker fails 7. Run after touching
`Attache/Files/`, the `LIST` verb, or `FileTransfer`'s scripts:

```sh
Tools/FilesCheck/run.sh
```

**`PipeRead` has one, and what it protects is a single line whose absence
costs whole cores.** `readUntilEOF` is how every pipe in this app is read, and
it exists rather than `readabilityHandler` because the raw API keeps firing
forever once the child exits — silently, with nothing on screen and nothing in
the log.

The check observes two things, and both are the invariant itself rather than a
proxy: the handler is **read back after EOF and must be nil**, which is the
cancellation (and which a handler that deadlocked before the assignment also
fails), and the **process's own CPU time across the settle window**, which is
the production symptom in the units it was reported in. Both are asserted in
*both* directions — the hand-written unfixed shape must leave the handler
installed and must burn a core — because a check that only exercises the fixed
path cannot tell "repaired" from "instrument broken".

The first version made exactly that mistake and it is worth knowing why, since
it looked complete: it counted deliveries, and `readUntilEOF` filters the empty
EOF callbacks before `onData`, so "no deliveries after the child exited" stayed
true with the self-clear **deleted**. Caught by an independent review, then
settled by mutation — remove the `readabilityHandler = nil` line and rebuild
the check against it. That is the way to confirm any change here still works:

```sh
sed 's|handle.readabilityHandler = nil|// gone|' Attache/Tmux/PipeRead.swift > /tmp/mutant.swift
swiftc -O -o /tmp/mut /tmp/mutant.swift Tools/PipeReadCheck/main.swift && /tmp/mut
```

Measured 2026-08-23: before, `11 cases, all pass`, exit 0. After, 10 of 29
cases fail and each names the burn — 0.303s to 0.309s of CPU per 0.3s window,
one full core.

**The premise that empty means EOF is measured here too, and it is the half
that would fail silently.** `readUntilEOF` turns "no bytes" into "stop reading,
forever" — so if a read could come back empty with the writer still open, this
is not a CPU bug traded for a smaller one, it is a pane losing the rest of its
output with nothing said anywhere. Three things hold it up and each is a case:
the descriptor is **blocking** (asked directly at three moments, since POSIX
only promises "0 means EOF" on a blocking fd and Foundation installs its
monitor lazily — a future version setting `O_NONBLOCK` would falsify the whole
file with no other symptom); a **signal delivered mid-read** does not surface
as empty, tested with `sigaction` and **no SA_RESTART**, because `signal(3)` on
BSD sets it and the kernel would otherwise restart the read for us — 19,383
signals across 300KB, nothing lost; and a **lull with the writer open** is not
mistaken for the end. Every reader in `Attache/` is on an anonymous `Pipe`, not
a pty — checked, and there is no `openpty`/`forkpty` anywhere in the Swift
sources; the pane pty belongs to libghostty and never reaches these handlers.

Unlike the other checks here it spawns real children and watches a real clock;
the margins are orders of magnitude wide, so scheduler noise cannot move it:

```sh
swiftc -O -o /tmp/pipereadcheck Attache/Tmux/PipeRead.swift \
  Tools/PipeReadCheck/main.swift
/tmp/pipereadcheck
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

**Screenshots need an awake display, and there is no way to wake one from
here.** `screencapture` answers `could not create image from display` and the
inspector's `/shot` composites the window to plain white — both of which read
as the app drawing nothing. Check before believing a blank capture:

```sh
system_profiler SPDisplaysDataType | grep -i 'display asleep'
```

`caffeinate -u` does not wake it, and neither `cliclick` nor
`osascript … System Events` works unless the process running them has been
granted Accessibility — an agent's shell usually has not, and the symptom is a
`-1712` AppleEvent timeout or cliclick's "Accessibility privileges not enabled"
warning followed by nothing happening. When that is the situation, say so and
hand the pixel-level checks to a human rather than reporting them as passed.

**tmux itself is the oracle for anything protocol-shaped.** Before writing code
against a notification or a command, run it: `tmux -C attach -t '=name'` over a
pipe prints the raw stream, and `tmux list-panes -F '...'` shows exactly what a
format yields. Several of the bugs listed below were found this way and none of
them were guessable from the documentation.

**UI behaviour needs real events.** `osascript ... click at` is unreliable
here; `cliclick` (Homebrew) delivers events the app actually receives:

```sh
cliclick c:x,y                  # click
cliclick dc:x,y                 # double-click
cliclick kd:cmd t:4 ku:cmd      # ⌘4
cliclick dd:x1,y1 dm:xa,ya dm:x2,y2 du:x2,y2   # drag
```

**A drag needs `dm`, not `m`.** This recipe used to read `m:` for the steps
between `dd` and `du`, and it silently does not work: `m` posts a *mouse moved*
event, which AppKit delivers as `mouseMoved(with:)`, so a view that implements
`mouseDragged(with:)` — every draggable thing in this app — sees nothing at all
and the gesture ends as a plain click. `dm` is the one that continues a drag.
Give it two or three intermediate points; one jump can land past the threshold
a view uses to tell a drag from a shaky click.

Then screenshot and look: `screencapture -x -o -R x,y,w,h out.png`. Move the
window to a known position first — the coordinates are global and a second
display puts it at a negative x.

**A self-capture cannot see through its own window.** The inspector's `/shot`
uses `CGWindowListCreateImage`, which composites that window and nothing
behind it, so on a translucent window it returns the material's no-backdrop
grey — the same picture at two window positions a thousand points apart,
differing by one step out of 255. Anything about translucency, blur or how the
chrome sits over a wallpaper needs `screencapture` (Screen Recording consent)
or a person. Say which one you had.

**Do not `screencapture` between `dd` and `du`.** Observed here: capturing
mid-drag sometimes ends the gesture, so the `du` arrives with nothing to deliver
to and the drop is lost. It looks exactly like the app dropping the action.
Capture the mid-drag state in one run and re-do the same drag without a capture
to check the result.

**Check what is frontmost before sending keystrokes.** `cliclick t:` and
`osascript ... keystroke` both go to whatever app is in front, and this app
loses front regularly during a test — anything the pointer touches that opens a
browser tab or a text-selection popup takes it. Every stray keystroke lands
somewhere real. `osascript -e 'tell application "System Events" to get name of
first application process whose frontmost is true'` before, and put the
`set frontmost of process "Attache" to true` in the *same* AppleScript as the
keystroke so nothing can get between them.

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

- **macOS 26 sibling overdraw.** A view that draws gets a backing layer 66pt
  taller than itself, for the title-bar scroll-edge effect, and the overhang is
  not clipped. Whichever sibling is added last wins. A view can have a correct
  frame, `isHidden == false`, alpha 1, and confirmed `draw(_:)` calls, and still
  render nothing. Check `addSubview` order first.
- **The sidebar's inset panel was the design, and then macOS 26 made it
  unusable.** On macOS 26 an `NSSplitViewItem` with sidebar behaviour draws the
  rail as an inset rounded panel, and `allowsFullHeightLayout` — which needs a
  toolbar, an empty one is enough — lifts it into the titlebar band so the
  traffic lights sit inside it. That was right, and deleting the panel to move
  the lights was wrong twice. It is gone now anyway, for a reason none of that
  touches: the panel arrives with the system's **Liquid Glass rim** around its
  inset margin, and that margin belongs to AppKit. On a translucent window the
  rim is a third kind of glass beside the rail's tint and the panes', and it
  cannot be tinted, covered or switched off. The rail is a plain split item and
  edge to edge; the window's `.fullSizeContentView` keeps the lights over it.
  Do not restore the panel to fix the lights — check where they actually are
  first.
- **Handing `NSSplitViewController` a split view brings the window up
  completely blank.** It creates and wires its own, in ways that setting
  `delegate` on a replacement does not reproduce, and there is no error: the
  window opens, the app runs, and nothing is drawn. `MainViewController`
  re-classes the instance AppKit already made instead — safe only because the
  subclass adds no stored properties and the instance really is a plain
  `NSSplitView`, which is checked on every launch.
- **A macOS material is not a pane of glass, and it is why the window's
  translucency is hand-rolled.** `NSVisualEffectView` is a frosted sheet with an
  opacity of its own that no tint painted over it can reduce — a window at 15%
  tint over one still barely shows the desktop — and its blur is fixed per
  material with no API to change it. `NSGlassEffectView`, macOS 26's own, tints
  the backdrop itself, so anything painted on top applies the colour twice.
  Both were offered as choices next to this app's own blur and both were
  removed on 2026-08-24: a blur radius the user can actually turn is what
  neither will give up, and three mechanisms meant every drawing site had to
  ask which one was live before it knew whether to paint. `git log` before that
  date is where they are if they are ever wanted again.
  The blur is the **window server's**, not `CALayer.backgroundFilters` —
  `WindowServerBlur` records why: a backdrop filter cannot reach under the
  panes' Metal layers, so it blurs the window's edges and not its middle.
- **The rail is painted twice and the panes once, and the second coat has to
  know it.** AppKit fills the whole window with the window's `backgroundColor`;
  `SessionSidebarView.draw` then puts the rail's fill on top of *that*. Two
  coats at alpha `a` leave `(1-a)²` of the desktop where one leaves `(1-a)`, so
  a rail painted at the panes' alpha squares what it lets through and the gap
  widens with the opacity slider instead of staying constant. Measured
  2026-08-24 at 67% window opacity: panes 33% of the backdrop through, rail
  11%. `AppSettings.railFillAlpha` is the corrected alpha — `extra/(1-a)` — and
  anything painting a *second* coat over the window's own must use it rather
  than the total it wants to reach.
  Two halves of one window can only be compared this way: solve each
  independently for the backdrop colour it implies and see which model makes
  them agree. Here one coat put them 2.5x apart and two coats 0.4% apart, which
  is what settled it. Do not compare the halves by eye or by a single reading —
  the backdrop is the user's wallpaper and it is not a constant.
- **libghostty claims ⌘ keys.** Its terminal view treats them as candidates for
  its own keybinds before the main menu is consulted. `TmuxTerminalView`
  overrides `performKeyEquivalent` to give the menu first refusal.
- **libghostty already matches file paths, and `mouse on` hides that
  completely.** Its default matcher has three branches — schemed URLs, absolute
  and `./ ../` paths, and bare relative paths like `src/config/url.zig` — and
  the comment on it in Ghostty's source reads "detect URLs and file paths in
  terminal output". None of it is visible here, because link detection is
  skipped *entirely* while the program in the terminal has mouse reporting on,
  and tmux runs with `mouse on`. ⌘-hover therefore does nothing at all and
  reads exactly like a feature that was never implemented. The one exception
  Ghostty allows is ⇧, and it then strips ⇧ back off before comparing against
  the configured ⌘ (`mouseModsWithCapture`) — so ⇧⌘ works out of the box and
  `TerminalLinkGesture` rewrites any other gesture into it. Two things follow.
  **Do not read the local ghostty checkout to decide what libghostty supports**:
  it is a different commit from the pinned submodule, and this was called
  unsupported on that basis before `strings` on the actual `libghostty.a`
  settled it. And **do not turn `link-url` off** to stop it competing with
  hand-written detection — that key deletes the whole default matcher, paths
  included. Measured 2026-07-31 against the linked binary.
- **The app used to get its `TERM` out of Ghostty.app, and the variable that
  did it is inherited — so do not let it be inherited again.** libghostty
  names the child `xterm-ghostty` and writes its `TERMINFO` from
  `GHOSTTY_RESOURCES_DIR`. That variable was never set by this app; it arrived
  from whatever shell launched it and named a path inside *Ghostty.app*, an
  unrelated application. libghostty checks nothing before choosing the name,
  so a Ghostty that had moved left every pane with a terminal nothing could
  look up: `tmux attach` answers `missing or unsuitable terminal` and exits,
  the rail keeps working from its own connection, and the app reads as alive
  with a blank content half. Measured 2026-08-09 with an isolated config and
  an isolated server: pointed at a directory that does not exist, **only the
  control client ever attached**.
  The description is vendored now (`Resources/xterm-ghostty.terminfo`, its
  compiled form in `Resources/terminfo`, both copied into the bundle as folder
  references) and `GhosttyTerminfo.adoptOwnResourcesAtLaunch` takes the
  variable over before the first surface exists.
  **`TERMINFO` has to be taken over in the same breath, and missing it is easy.**
  libghostty rewrites `TERMINFO` only for the surfaces *it* spawns; every other
  child of this app — the control-mode `tmux -C`, ssh, the git tool's program —
  gets it by plain inheritance. A first version of this change took only
  `GHOSTTY_RESOURCES_DIR`, and the live app's control client was still measured
  carrying `TERMINFO=/Applications/Ghostty.app/…`. The two are **cleared first
  and only then filled**, never overwritten in place, and each write is
  **read back**: `setenv` can fail, and a single failed write over the
  inherited pair leaves this bundle on one name and another application's on
  the other — a half-owned environment that reads as owned from either name
  alone, and that every child inherits. Clearing first makes the worst case
  "neither is set", which libghostty and ncurses both already handle.
  `Decision.unownedVariable` reports what the environment actually says rather
  than what was intended, and the surfaces pin `xterm-256color` when it is set. What is
  deliberately *not* scrubbed: `PATH`, `MANPATH`, `XDG_DATA_DIRS` and
  `GHOSTTY_BIN_DIR` still mention Ghostty on a machine that has it, because
  those are the user's own shell exports and rewriting them would change what
  their panes can run. Four measurements hold the rest up
  and none are guessable: `TERMINFO` is **written** from the variable rather
  than passed on (a dead resources dir plus a valid inherited `TERMINFO` still
  failed); the resources directory itself is **never opened** — `TERMINFO` is
  `<dir>/../terminfo` by string arithmetic, which is why the directory this
  app names holds only a README; an absent variable and a present-but-empty
  one both take libghostty's own `xterm-256color` branch; and the compiled
  entry this repository ships is byte-identical to Ghostty's, from the same
  pinned commit. The rule to keep: **no branch may fall back to the inherited
  value.** A missing bundled entry *unsets* the variable, because restoring
  Ghostty.app's path there would quietly reinstate the whole dependency, and
  only on the machines where something was already wrong.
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
- **`clickCount == 1` is not a reliable click test.** Synthesised events carry
  0. Track that a press started on the view instead.
- **Autocorrect eats Return in inline editors.** The system completion popup
  takes the key that was supposed to commit. Disable text completion and the
  field editor's substitutions.
- **libghostty answers as a terminal, and the answers go out as keystrokes.**
  The surface's write callback is the pane's keyboard, but libghostty is a real
  terminal and also speaks for itself on it — device attributes, cursor
  position, and, once a program enables mouse tracking, a pointer report on
  every refresh. tmux is the pane's actual terminal and has already answered,
  so the program gets a second reply it never asked for. Measured 2026-07-26:
  **705 unrequested `send-keys` to one pane in two minutes**, all of them SGR
  mouse reports. Harmless against a TUI, command-line text against a shell
  prompt. `TerminalReply` filters them out on the bytes. It cannot be done on
  provenance: a keystroke's write callback arrives asynchronously on the same
  queue as a mouse report, so the call stack carries nothing to key off.
  **That filter is not in the path any more.** It was on the write callback the
  pane renderer owned, and deleting the renderer on 2026-07-31 took its last
  call site with it: `TerminalReply.swift` and its check tool are still here and
  still correct, but nothing calls them. Everything libghostty writes now goes
  straight down the pty that `tmux attach` is reading.
- **Mouse input reaches tmux now, and the note that said otherwise was true of
  a version that no longer exists.** The comment at `rightMouseDown` recorded,
  on 2026-07-29, that neither a right-click nor a left click produced a single
  outbound byte — measured against the pane renderer, where the app sat in the
  middle. On the `tmux attach` surface it is the opposite: **clicking a window's
  name in tmux's own status line switches windows**, measured 2026-07-31 by
  clicking one and watching `#{window_id}` change from `@124` to `@101`.
  Two things follow, and both are load-bearing for `TerminalLinkGesture`.
  Any NSEvent this app synthesises and hands to libghostty is real input as far
  as the program in the pane is concerned — a fabricated mouse move on a
  modifier press would send motion the user never made to whatever is tracking
  the mouse. And a press-drag-release sequence has to be rewritten as a whole or
  not at all, because libghostty decides *per event* whether ⇧ keeps it local,
  so rewriting only the press hands tmux motion with no press under it.
- **`%output` is written for a terminal we are not.** tmux's wiki says it is
  "exactly what the application running in the pane sent to tmux", carrying
  escape sequences "as expected by tmux (so for `TERM=screen` or `TERM=tmux`)" —
  the pane's raw bytes, before tmux's own parser. libghostty emulates xterm. Line
  up the two escape tables and the *string*-introducing finals are `P X ] ^ _ k`
  for tmux against `P X ] ^ _` for Ghostty, so the gap is exactly `ESC k`,
  screen's window-rename string. Ghostty logs it as an unimplemented action,
  drops it, returns to ground, and draws the title behind it as ordinary text.
  With `TERM=tmux-256color` oh-my-zsh sends one before every command and one
  before every prompt, so every command's output arrived with the command name
  glued to its front and the working directory on the line beneath — which reads
  as `echo` being broken, not as a terminal gap. `TmuxRenameString` removes it.
  Three of its rules had to be measured, because the sequence does not behave
  like it looks: **BEL does not terminate it**, **any `ESC` does and is then
  reprocessed as a fresh sequence** (so there is no terminator to match, and the
  trailing `ESC \` is passed through as a bare ST that Ghostty no-ops), and **an
  unterminated one expires after five seconds** — without that last one a stray
  `ESC k` in front of a plain-text file eats the whole file, because plain text
  holds no escape byte to get out on. Verified on tmux 3.6a; the table diff is
  read from Ghostty's source at the pinned commit.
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
- **Hiding the active window used to undo itself.** Hiding sends tmux nothing
  about hiding — only a `select-window` for the row to move to — and the sync
  that follows ran before tmux could answer, so tmux still named the row that
  had just been hidden and the "tmux made it active again, put it back" rule
  fired on it. ⌘W therefore only ever switched windows. `hidingActiveWindow`
  is the latch that tells the two apart.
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
- **A `readabilityHandler` that ignores empty data never stops running.** A
  dispatch read source on a pipe is *permanently readable* once the write end
  closes: `read` returns zero bytes at once and keeps doing so. The obvious
  handler — `guard !data.isEmpty else { return }` — therefore does not go quiet
  when the child exits; it is re-entered as fast as the queue can run it. There
  is no error, no log line and nothing on screen. The only symptom is a warm
  machine. Measured 2026-08-23 against `/bin/echo`: **1,552,268 calls in the
  two seconds after the child exited.** The live app the same day, up fourteen
  days, was at **1313% CPU** — 18 of its 39 threads spinning, 16 of them from
  helper channels to the `mini` host that had died and been replaced in the
  ordinary way and 2 from a control client that exited on its own, two pipes
  each — with 83% of the whole machine in the kernel. Clearing the handler is
  what cancels the source, so `FileHandle.readUntilEOF` does it in one place
  and nothing else in `Attache/` may set `readabilityHandler` directly. Note
  what let it survive: all three sites looked correct, `stop()` on the control
  client *did* clear its stdout handler, and the case that leaks is the one
  where teardown is never reached at all.
- **A reader installed before `run()` is not covered by its own self-clear,
  because a launch that fails produces no EOF.** `readUntilEOF` repairs itself
  when the write end closes — and when `Process.run()` throws, *no child ever
  existed to close it*. This process is still holding the write ends open
  through the `Pipe`s, so the source never fires, never clears, and keeps the
  handle alive. In `RemoteHelper` the stdout closure also captured `child`
  strongly, closing `child` → `Pipe` → `FileHandle` → handler → `child`, with
  nothing left to break it: `process` is still nil on that path, so
  `tearDown`'s `process = nil` clears nothing. `channelFailed` then schedules
  another attempt. Measured 2026-08-23 by reverting the fix: **160 descriptors
  held after 20 failed launches, 8 per attempt** — at the retry floor of one
  per thirty seconds that is roughly 960 an hour, and it accelerates, because
  descriptor exhaustion is itself a reason `posix_spawn` fails. The rule now:
  **every pipe reader goes in after its `run()` succeeded, never before**, at
  all three sites. `RemoteHelper` also holds `child` weakly, since the capture
  is only ever used for the identity test in `consume` and a deallocated
  `Process` is by definition not the current channel. `SSHPreflight` retries
  the same way and leaked two an attempt; `TmuxControlClient` does not retry
  today — `TmuxSessionConnection.start` reports the failure and stops — so it
  was bounded, and would stop being bounded the moment issue #4 adds a retry.
  Found by an independent review, not by the check: the leak predates
  `readUntilEOF` and the CPU work did not touch it.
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
