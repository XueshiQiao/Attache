# Attaché TUI (`attache-tui`)

Attaché's terminal client: a rail of tmux sessions and windows on the left,
a live agent chat page or real `tmux attach` in the center, and optional tools
on the right. tmux owns every session, window and pane; quitting
`attache-tui`, or losing the SSH connection it runs over, leaves all of them
running.

`brew install XueshiQiao/tap/attache` installs it built. From source, first
build `attache-host` (see `../BUILDING.md` — either install it to
`~/.local/bin/attache-host` and run `attache-host setup`, or run
`(cd ../host && ./build-all.sh)` so `attache-tui` installs and updates it
automatically on local and remote hosts), then build and launch the TUI:

```sh
cargo build --release
target/release/attache-tui                 # the default tmux server
target/release/attache-tui -L some-name    # another server
```

Run it directly in Ghostty, kitty, WezTerm, iTerm2 or Terminal. Inside a pane
of the server it would show, it refuses (it would draw itself inside itself).

## Using it

The screen is three columns: the rail (sessions, their windows, the usage
block, a footer), tmux, and — when opened — a tool on the right, chosen by
the tabs in its header: Git (lazygit), PRs and Issues (the pull requests
and issues, on GitHub, of the repository the current window's folder is
in), and any terminal program added with Add Tool… (htop, macmon, yazi…;
see "Your own tools" below). Each divider can be dragged.

Each tmux session is a heading drawn as a band across the rail (the current
session's a step lighter), with how many windows it shows and how many of
their agents wait on you at its right; with more than one host, each
machine is a heading above its sessions — its name in capitals on a band
tinted toward the accent, with a blank row above it and what its
connection is doing (online, connecting…, or ssh's own words) beside it.

A window with Claude or Antigravity in it shows its **chat page** in the
middle instead of the terminal; `Ctrl-] t` (or the
page's Terminal button, or the window's menu) switches to the terminal and
back, and the terminal keeps running under the page either way. Each
window is an entry of two lines beside a picture two rows tall: the icon
the person chose for the folder in `~/.config/attache/config.toml`'s `[[icon]]` tables (read
through `attache-host icons`, at start and on every right-click of the
rail; see `docs/project-icons.md`) — drawn as a picture in Ghostty, kitty,
WezTerm and iTerm2, laid on the highlight's colour on the selected row so
a transparent corner does not show as a square, and as its letters on the
picture's own average colour elsewhere — else the repository's initials
on a colour worked out from its name, or an outline when the folder is in
no repository. The agent's badge (its mark on a chip of its colour,
`assets/agents/`) sits on the picture's bottom-right corner, two cells
wide, where the terminal shows pictures. The first line is the window's heading, and it comes from one
place, the pane's title (the agent's pane, else the active one): the
name a person gave it with Rename (`attache-host rename`, the same name
across every client), else what the conversation is about
(the title Claude writes there), else the agent's name, else the program
running. A shell's own title and the tmux window's name are not used.
Then come its tag dots and how long the agent has been in its state; a
finished turn nobody has looked at is bold. The second line is the
agent's mark in text (only where the badge cannot be drawn), the repository and branch (read from the HEAD file, no
`git` started; the branch left out when it is `main`) and, at the right,
what the agent is doing: needs you, working, done, idle.
`sidebar_shows_git = false` and `sidebar_shows_agent_text = false` in
`~/.config/attache/config.toml` (see Settings, below) take the place or the
state away (the state then becomes a dot on the first line); an entry is
always two lines, the picture's height.

| where | what |
|---|---|
| a window row | click opens it, double-click renames it, drag reorders it within its session or moves it into another (onto a session's row: first; onto a window: after it; a session's last window asks first, since tmux then ends that session), right-click: Show Terminal / Show Chat (with an agent in it), Rename…, Restore Title (once renamed: the program in the pane may title it again), Tags ▸, Split ▸ (right or down, a new agent like the pane's or a shell), Fork ▸ (with Claude in it: a copy of its conversation in a new window, to the right or below), Zoom Pane / Restore Panes and Close Pane… (asks first) once the window has several panes, Open in Finder, Copy Path, Save as Project…, New Window, New Folder…, Open Project ▸, New Project…, New Session…, Hide From The Sidebar, Kill This tmux Window… (asks first) |
| a session row | click opens it, ▸/▾ folds it, double-click renames it, right-click: Rename…, New Window, New Folder…, Open Project ▸, New Project…, New Session… |
| an agent's line inside a window | (a window split into panes with an agent in more than one) click makes that pane tmux's active one, and the chat page shows its conversation; double-click renames that agent; right-click: the window's menu, its Rename for that agent |
| anywhere else on the rail | right-click: New Window, New Folder…, New Session…, Open Project ▸, New Project…, Show Hidden Windows, Tools ▸, Add Host…, Keyboard Commands… |
| tmux in the middle | right-click: the current window's menu, ending in tmux's own menu |
| "N hidden · show" | shows the session's hidden windows again (hiding never touches tmux) |
| " Git ", " PRs ", " Issues " … at the top | opens that tool, or closes it when it is the one up; when they do not all fit, the last button is " ⋯ ", the Tools menu |
| " ⋯ " in the tool's header | the Tools menu: every tool, grouped by what it follows, and Add Tool… |
| the usage block | each provider's 5-hour and weekly use; hover for every window and when it resets |

**Fork** copies a conversation and leaves the original as it is. On the
window's menu it copies every finished turn. On a message in the chat page,
right-click has **Fork From Here**: on something you said, the copy has the
turns before it and your words wait in its draft, to be changed and sent; on
anything the agent said or did, the copy has that whole turn too. The copy is
named `⑂` and the original's name, and says at the place it leaves the
original what it was forked from; a click there goes back. Files are not
copied: both work in the same folder. Claude only, so far
([docs/fork-conversation.md](../docs/fork-conversation.md)).

**New Folder…** makes a folder and opens a window in it with an agent
already started: its name, the folder to make it in, and what to start.
The place begins as the folder most saved projects are in and can be typed
over; ↑ ↓ in it (or a click on ▴ ▾) go through the window's own folder and
the folders the other projects are in. What to start is one of the
`commands` in `~/.config/attache/config.toml` — the list the phone offers
when a project is saved; without one, the commands the saved projects run —
or a shell and nothing else. A name that is taken, or a place that does not
exist, is said in the dialog and nothing is made. The folder is not saved
as a project: Save as Project… on its window does that. It works on a
remote host the same way, in that host's folders.

A question that only needs a yes or no (Kill, Close Pane…, Delete Tag…,
Remove Project…) is asked where the click that chose it was, with Cancel
under the pointer and the other button to its left (to its right at the
screen's left edge, where there is no room); chosen with the keyboard, it
is in the middle of the screen, as a dialog with something to type into
always is.

A window split into panes can run an agent in each. When more than one pane
of a window has an agent, the window's entry stays one entry — headed by
its repository (else its folder), with the branch, how many agents and the
most urgent state on its second line — and each agent is a child line
inside it (`├ ✳ topic   state`, in tmux's pane order, the active pane
marked ▸), all inside the selection's card. The content half shows the
window the way tmux lays it out: tmux's own drawing of every pane, border
and status line, with a chat page drawn over each agent pane — each page
sits exactly where tmux has that pane, so dragging a border (tmux's, the
mouse goes to tmux) moves the pages with it, and zooming a pane shows that
page alone. A page fills its pane completely or not at all: a pane with no
agent, one narrower than 30 columns or lower than 8 rows, and one switched
to its terminal show tmux's drawing. `Ctrl-] t` turns only the active pane
between its page and its terminal; the window's own Show Terminal shows
all of tmux. The keyboard is the active pane's — its page's composer, or
tmux when that pane shows its terminal — and a click on a page makes its
pane the active one. When the window is bigger than the content half
(another client sized it), the pages cannot line up with tmux's, so the
page is drawn the old way: one at a time, with a row of tabs at its top,
one per agent. Which conversation that page shows is tmux's active pane,
so a click on a child line or a tab is a `select-pane`, and choosing a
pane with tmux's own keys moves the page the same way. A zoomed window
(`Ctrl-] z`, the page's Zoom button, or tmux's own) says so — "⤢ zoomed"
at the front of its entry's second line, and "⤢ Zoomed · 1 of N panes ·
Restore" over its page — and shows its one pane with those tabs, and a tab or a child line zooms the pane it names
(`select-pane -Z`) instead of giving the window its panes back — Restore
(or `Ctrl-] z` again) does that; double-clicking a child line renames that agent, and its
right-click menu's Rename and Restore Title are that agent's. When all but
one are gone the children go too, and the entry is that agent's again.

`Ctrl-]` and then:

| key | does |
|---|---|
| `a` | the agents dashboard, over the rail and the content half (below) |
| `w` | the grid: the lit tags' windows at once (below); from a window shown large over it, back to it; on it, close it |
| `n` / `p` (or ↓ / ↑) | next / previous window, across sessions in rail order |
| `1`–`9` | that window of the current session |
| `s` / `S` | next / previous session |
| `c` | new window in the current session |
| `r` / `h` / `x` | rename / hide / kill (asks) the current window |
| `m` | the current window's menu, driven by the arrow keys |
| `t` | the current window's chat page / its terminal; in a window split into panes, the active pane's alone |
| `e` | the model and effort of the agent whose chat page is in front (below) |
| `%` / `"` | split the pane in front: beside it / below it. Its agent again, as a new conversation (`attache-host split`), when its chat page is showing; the shell in its folder when its terminal is |
| `z` | tmux's zoom: the pane in front alone, or every pane back |
| `X` | close the pane in front (asks first; a window's last pane is closed by killing the window) |
| `g` | open or close the Git tool |
| `P` / `i` | open or close the pull requests / the issues of the window's repository |
| `T` | the Tools menu: every tool, and Add Tool… |
| `Tab` (or `o`) | move the keyboard between tmux and the tool |
| `b` | hide / show the rail (tmux gets the width) |
| `q` | quit attache-tui; tmux and everything in it keep running |
| `Ctrl-]` | a literal `Ctrl-]` to the pane |

The model and effort are on the chat page's status line; a click there,
`Ctrl-] e`, or a bare `/model` or `/effort` in the draft opens a card over
the draft. ↑↓ picks the model, ←→ the effort, Enter switches, Esc closes; the
mouse does all of it too. Claude is switched for that session only; agy saves
a choice as its default, and the card says so. The card waits until the agent
says it switched, and when Claude warns that the conversation is cached for
the current model, its warning is shown there to agree to. An agent that is
working, or has unsent text in its own input box, is not switched.

A bare `/resume` (or `/continue`) in the draft opens a card that lists the
conversations the agent can go back to, newest first, instead of the agent's
own list in its terminal. ↑↓ or the wheel chooses, typing searches (every word,
in titles and branches), Enter resumes, Esc closes; a click chooses and a
second one resumes. The one this pane is on is marked, and one that is open in
another window is gone to rather than opened twice. The page changes when the
agent has. If Claude asks something first — it does for a long conversation
left for long — its question is shown over the draft, to answer there. An agent
that is working, or has unsent text in its own input box, is left alone. With
an id or a name after it, `/resume` goes to the agent as typed.

The agents dashboard (`Ctrl-] a`) shows every agent on every host at once:
the ones waiting on you in a band at the top (only when someone is), a
board below — a column per tag, the same tag on two hosts one column, a
card per window with an agent in it — and on the right the subscriptions'
usage above a shelf of the ones that finished and that you have not looked
at yet. A card leads with the window's name; the project is the rail's
picture on its left and its name under the title; the agent is its small
icon at the end of that line (Claude is Claude Code's pixel crab, which
walks while it works, waves when it needs you and sleeps when idle). Only a
card that is working, waiting or done carries a colour. On a terminal with kitty's picture protocol
(Ghostty, kitty, WezTerm) the cards and bars are rounded pictures; elsewhere
they are coloured cells.

The rail's title — the Mac app's briefcase and "Attaché" — is the
dashboard's button: click it to open the dashboard. The dashboard draws the
same title in the same place, and clicking it there goes back to the
windows, so that one spot switches between the two. From outside the terminal, `attache-tui --dashboard` opens it
in the attache-tui you looked at last (or puts it away if it is up in front
of you) and brings that terminal app forward — bind it to a global shortcut
in whatever runs commands on a key (HyperCapsLock, Raycast, skhd…). It finds
the TUI by `~/.local/state/attache/summon/<pid>`, touched whenever a TUI's
terminal gains the focus, and signals it with SIGUSR2. `open -a` cannot pick
a tab, so a TUI in a tab behind another opens its dashboard there. `attache-tui --show '$1' @31` is
the same for one window (`attache-host show @31` runs it). Click a card (or select one with the arrow keys and
press Enter) to go to its window; `n` goes to the newest finished one, `d`
turns the shelf off and on, Esc puts the dashboard away. Every word on it is
attache-host's, the same `agents --watch` the rail reads; a window under the
dashboard does not count as looked at.

The grid shows a tag's windows at once in the content half: click ▦ at the
end of a tag's chip, or `Ctrl-] w` for whatever chips are lit. Where the
content half is at least 162 columns wide, one window is open in the middle,
its whole page or terminal as without a grid, and every window of the tag is a
card at its right, in two columns from 218. Each is headed by its picture and
name as on the rail, with the last question, the answer to it from the
beginning (its end while the agent works), and what it asks of you; the wheel
reads on. A click on a card, or on the rail, opens that window in the middle
with the keyboard, and no card moves. Of a window split into panes the middle
has one agent's page, with a tab for each, and its terminal has every pane;
its card is of the agent that needs you, if one does. An answer is given on the card without
opening it. The more windows, the lower the cards: with about twenty each has
a row of the question and three or four of the answer, and none is left out
before there are more than forty; one too low for what its window asks says so,
and a click opens it. Made narrower, by a tool at the right or a wider rail,
the half gives up cards first and the middle stays.

"Grid" at the top right, or ▦ in a narrower terminal, has them as tiles
instead: nine at most, fewer in a small terminal (60 columns by 18 rows each
at least). A click gives a tile the keyboard, with a draft and the status line
in rows every tile keeps for them, so nothing moves. The windows with no tile
are names on one row at the bottom, one that needs you first. A double click
opens a window beside the cards or, where they do not fit, shows it large, and
Esc or `Ctrl-] w` goes back; there, and on the tiles, Esc never stops an
agent: Stop is a click.

Either way the window with the keyboard is tmux's current one, so every other
`Ctrl-]` command acts on it. Nothing scrolls, and nothing changes places by
itself. A window with no conversation shows its terminal, to look at only
until it is open. tmux's windows are not moved; the one in the middle is sized
to it, as beside a tool. It shows this machine's windows only, for now.
`docs/tui-grid.md` has the design.

Tags, projects and usage come from attache-host (`~/.local/bin/attache-host`,
which the TUI installs at start from `host/dist/` — see "Other machines");
without it those items are greyed out. The
Git tool runs
`git_tool_command` from `~/.config/attache/config.toml` when set, else
lazygit — as this program's child, not a tmux window.

### Your own tools

Any terminal program can be a tool on the right (Ctrl-] T, then Add
Tool…). Each one follows something, and that decides when it gets a new
copy and which machine runs it:

| follows | a new copy when | runs on |
|---|---|---|
| the window's folder (`folder`) | the current window's folder changes | the current window's host |
| the window's host (`host`) | the current window is on another host | the current window's host |
| nothing (`local`) | never | this machine |

A tool out of sight — another tab, the side closed, another folder — is
paused (SIGSTOP), not ended, and shown again exactly where it was; a
folder tool keeps its copies for the last three folders. A program that
quits leaves its last screen, and Enter runs it again. Add Tool… takes a
name and writes the program's full path, found on this machine and on
every connected host; a host that had no path then says so in the tool's
place, and a click looks it up there. `docs/tui-tools.md` has the design.

## Settings

`~/.config/attache/config.toml` holds the TUI's settings. A missing file uses
defaults. Any invalid line is reported in the footer at startup rather than
silently ignored.

```toml
sidebar_shows_git = true          # the repository and branch on a window's second line
sidebar_shows_agent_text = true   # what the agent is doing, at its right
git_tool_command = "lazygit"      # the Git tool
tmux_socket = ""                  # this machine's server: a -L name, or a path for -S
local_label = ""                  # the rail's heading for this machine, instead of "This machine"
resume_after_tmux_restart = true  # after tmux restarts, put each agent back on its conversation without a click

[[tool]]                          # a program of your own on the right (Add Tool… writes these)
name = "htop"
program = "/opt/homebrew/bin/htop"  # a full path, always: a bare name is refused
args = ["-d", "20"]
scope = "host"                    # "folder" (the default), "host" or "local"
keep_running = false              # true: left running when out of sight instead of paused
[tool.program_on]                 # its full path on each other host
mini = "/usr/bin/htop"

[[host]]                          # another machine, reached over ssh
name = "mini"
ssh = "mini"                      # an ~/.ssh/config alias, or user@host
```

Optional `[[host]]` fields: `tmux_path` (else tmux is looked for on the
host), `tmux_socket` (a `-L` name, or a path for `-S`), `git_tool_command`
(run on that host, through its login shell), `ssh_config` (`ssh -F`) and
`label` (the rail's heading instead of `name`; `name` stays the host's
identity everywhere else).

## Other machines

Every `[[host]]` is in the rail beside this machine, under a heading of its
own. Clicking one of its windows — or `Ctrl-] n` / `p` past the last window
of a host — puts that host in the middle; the others stay listed and keep
following tmux. A host is reached over ssh with one connection (an ssh
master under `~/.local/state/attache/ssh/`) that every later process rides,
which a restart keeps and a quit ends. Hosts connect in the background
without asking anything, so one that needs a password or an answer about
its key says so under its heading (hover it for all of what ssh said).
Clicking that heading runs ssh in the middle, where it asks the ordinary
way; once it has connected the terminal comes back and the host is listed.
Clicking the heading of a host that is connected folds its windows away
under it, and clicking it again brings them back; a restart keeps the fold.
**Rename…** on a heading's right-click menu changes what the heading says —
`local_label` for this machine, `label` in the host's block — and nothing
else: an empty name gives the default back.
**Add Host…** on the rail's right-click menu takes a name and an ssh
destination, appends the block to `config.toml` (nothing above it is
touched) and connects it the same way. To start with a host in front:

```sh
target/release/attache-tui --host mini
```
A host needs tmux; `attache-host` (`~/.local/bin/attache-host`) is installed
there when the TUI connects, from `host/dist/` beside it (run `host/build-all.sh`
first): only over nothing or an older version, never a newer one. This
machine's `attache-host` is checked the same way at startup. Usage is always
this machine's. A top-level `tmux_socket` picks this machine's server;
`-L`/`-S` on the command line shows that one server alone. See
[../docs/tui-remote.md](../docs/tui-remote.md) for the multi-host design.

## Usage

The numbers come from AIUsageKit's shared cache, passed on by `attache-host`'s
`usage --watch`. `attache-tui` also refreshes that cache directly through
AIUsageKit's Rust crate in its own process: once at startup, every five minutes
while its terminal has focus, and on regaining focus when the last refresh is
five minutes old — never while in the background. When another client already
refreshed the cache recently, the cache is young and no provider query is
started. Over SSH the TUI does not query providers, since a remote process
cannot read the macOS keychain where Claude keeps its sign-in.

Hovering the Usage heading, or a provider's row, says when each provider's
numbers are from and who is refreshing them.

Remote and mobile clients over SSH also need a process inside the Mac's
desktop login session to perform refreshes on demand. `attache-tui` listens on
`~/.local/state/attache/desktop.sock` (`desktop.rs`) and answers
`usage.refresh` directly, so no separate desktop app is required. Whoever
listens first keeps the socket; an instance that found it taken retries
whenever its terminal gains focus, taking over if the previous listener quit.
An `attache-tui` started over SSH does not listen.

## Pull requests and issues

The PRs and Issues tabs list what `attache-host github` reads (through
`gh`, GitHub's own CLI, with its login) for the repository the current
window's folder is in: thirty rows at a time, newest change first, each
with its state, number and title, and under it who, when, a pull
request's checks and review, the comments and the labels. The tab's label
carries how many are open. Switching to a window in another repository
takes the tab there.

| where | what |
|---|---|
| a row | click, or Enter on the selected one, opens it: its description as Markdown, then the comments and a pull request's reviews, oldest first |
| `open` `closed` `merged` `all` | the filter; a click, or `f` for the next one |
| ↑ ↓ `j` `k`, PageUp / PageDown, `g` / `G`, the wheel | move in the list, or scroll what is opened |
| `o` / `y` | the selected or opened one in the browser / its link to the clipboard (over ssh `o` copies too: the browser would be the host's) |
| `r` | ask GitHub again |
| `Tab` | the other of the two lists |
| "Load 30 more…" | the row after the last one, when GitHub has more |
| `Esc` | from an opened one back to the list; from the list, the keyboard back to tmux |

Nothing is asked on a timer: GitHub is asked when a tab is put up, when
the filter changes, on `r`, when an item is opened, when more is asked
for, and when the current window turns out to be in another repository —
one attache-host, which starts one `gh`, each time. Without `gh`, without
a login, in a folder GitHub does not host, or with an attache-host older
than 0.3.24, the tab says which it is. Putting one of these tabs up stops
lazygit (it starts again with its tab): one tool up is one tool running.

## The chat page

Everything on it comes from `attache-host`, keeping every Attaché client
consistent: the conversation from `follow`, what the agent is doing from
`agents --watch` (one for the host), and what is on its screen from
`agents --watch --pane` (only for the page in front). Every key reaches the
agent through `attache-host input`, which names the screen it is for and
reads the screen again before pressing anything — never `send-keys`.

| part | what |
|---|---|
| header | the agent, its model, context, cost and cache, from its status line; Terminal |
| your messages | each in a frame, right-aligned, with no ground — see below |
| the conversation | Markdown: headings, lists, quotes, inline code, code blocks highlighted with Copy, tables in box lines with Copy over them (cells wrap when too wide); each run of thinking and tool steps folded into one line — click it, then a step for its command, diff and output |
| the docks | a permission menu (digits or clicks; an answer with a risk takes a second press), a question (digits, Enter submits a multiple choice), a panel (arrows, Tab, Enter, Esc), the working line (Esc stops the turn) |
| pictures | `![alt](…)` from a file on this machine (a relative path from the agent's folder), a `data:` address or the web (fetched once with `/usr/bin/curl`), and closed ```` ```mermaid ```` blocks drawn by `attache-host mermaid`; click a picture to open it |
| the composer | Enter sends; Shift+Enter, Alt+Enter or Ctrl-J adds a line, and the lines arrive as lines (attache-host pastes them; a `!` or `/` message has its first key typed and the rest pasted); Esc twice, or Ctrl+C with nothing selected, clears the draft — while the agent works the first Esc stops the turn instead, and no Esc on an idle page reaches the agent; PageUp / PageDown and the wheel scroll. It edits like a Mac text field: a click puts the cursor where it lands, a drag selects, a double click takes the word and a triple click the line, Shift+click and Shift with an arrow, Home or End select, Cmd+A selects the whole draft (see "Cmd keys" below); typing, pasting, Backspace or Delete replaces the selection, Ctrl+C or Cmd+C copies it, Cmd+X cuts it, Esc lets it go |

Your messages are framed like the composer (with no background fill and a
border one step brighter than the composer at rest), aligned on the right. The
top edge says which of your messages it is in
the conversation (`#12`, counted from the file's start by attache-host) and
`2h since last · cache expired` when the prompt cache had lapsed before it
went out; the bottom edge says when it was sent (`14:32` today, `11-30
14:32` before) and Copy. A queued message is dashed and says `queued`; the
one Alt+Up or Alt+Down put at the top has its frame in the accent.

Each of the agent's turns ends in one line, a hook from the left:
`╰─ took 3m12s · 14:35 · in 1.2M · 97% cached · out 3.1k · 62 tok/s ·
$1.13 · +42 −7 · 14 req · Copy`. The length belongs to the turn, not to a message:
a message sent while the agent works is answered inside the running turn,
so two questions in a row share one edge after both answers. `took`
becomes `stopped after` when you interrupted it, and `⠙ working 41s`
while it runs. `in` is everything sent over the turn's requests — each
sends the whole conversation again — and `cached` the part read from the
cache; `tok/s` is the output, thinking included, over the requests' time
from going out to their last record (the wait for the first token is in
it, running tools is not). The cost is at list price, from LiteLLM's table as ccusage and CCSwitcher
use it (`host/src/prices.rs`). What does not fit goes least used first —
requests, lines changed, input, output, rate, cache share, cost — and Copy, which copies the
turn's words, stays. A click on the line opens a second one with the rest:
tools and failures, files, thinking, cache written, model time. agy's
turns have fewer numbers: its transcript has no request times, cache
writes or thinking, and it is not priced.

Every frame and edge carries Copy because a selection dragged across lines
in the outer terminal takes the bars with it. The numbers come from
attache-host 0.3.27; with an older one a frame has only Copy and there are
no edges. The running clock is the one thing on the page that redraws on
its own: one wake a second, only while it is on screen, and it starts no
process.

The agent's side is held to a reading width (`reply_width`): four fifths
of the column, at least 72 cells, at most 100 — a chat whose replies run
the whole width of a wide terminal reads oddly.

The privacy guard's placeholders show as their real values on an amber
tint, asked of `guard reveal` on this host and kept in memory only; hover
one for the placeholder the model saw, click it to copy the value.

Text on the page is selected with the mouse and copied when the button is
let go: drag for any stretch (past the top or the bottom the page scrolls
under it), double-click for a word, triple-click for a whole line as it was
written. Ctrl+C copies the selection again; the right-click menu has Copy
and Copy Message (the message under the pointer, as its Markdown). What is
copied is what was said — no quote bars, margins or card edges, lines the
column wrapped joined back — with the guard's real values in it. It goes
out as OSC 52, so it reaches the clipboard of the machine the terminal is
on, over ssh too (Terminal.app ignores OSC 52; there, when attache-tui runs on
the same machine, pbcopy does it).

Pictures are shown the best way the terminal allows, asked of it at
startup rather than guessed from its name: the kitty graphics protocol
(Ghostty, kitty, WezTerm; each picture is sent once and the visible part
placed on every frame), iTerm2's inline images, or else half-block
characters — two pixels a cell, which every terminal shows, Terminal.app
included; there a diagram stays code, its lettering being unreadable.
A menu or a dialog hides the pictures while it is open.

Not there yet: attaching files.

## How it is put together

| file | what it does |
|---|---|
| `rail.rs` | the rail: rows, clicks, drag to reorder or into another session, the usage block and its tooltip |
| `chat/` | the chat page: `mod.rs` the model and its attache-host streams, `rows.rs` the rows and how they fold, `markdown.rs`, `text.rs` (wrapping, colours, the guard's values), `view.rs` (drawing, clicks, keys), `composer.rs` |
| `agents.rs` | attache-host's agent rows, screen readings and `input` rules |
| `actions.rs` | the menus' items and what each does — tmux commands by id, attache-host commands |
| `overlay.rs` | context menus with submenus, dialogs with text fields, tooltips |
| `sidebar.rs` | the tool on the right: its tabs, Git and your own tools (each in an emulator of its own), paused copies, Add Tool… |
| `github.rs` | the PRs and Issues tabs: attache-host's rows as a list, one of them opened as a page |
| `host.rs` | attache-host: tags, projects, `usage --watch` |
| `aiusage.rs` | the TUI's own share of refreshing usage, through AIUsageKit's Rust crate |
| `cluster.rs` | folds emoji sequences into one cell, as tmux does (below) |
| `embed.rs` | alacritty_terminal runs `tmux attach` on a pty and keeps its screen; each frame copies that grid into the content half |
| `control.rs` | one `tmux -C attach -f no-output,ignore-size` client: the rail's lists come from it and every rail click becomes a command on it |
| `input.rs` | keys, mouse and paste re-encoded the way tmux expects them, following the modes tmux set on the emulator |
| `outer.rs` | asks the outer terminal its colours once at startup (OSC 10/11, ended by DA1) |
| `model.rs` | the parsed `list-sessions` / `list-windows` / `list-clients` replies |
| `tmux.rs` | finds tmux by full path, one-shot commands, version and id checks |

Core invariants (see the repository's `AGENTS.md`): tmux is
targeted by id only; any notification is answered by reading the lists
again through the control client, so nothing runs on a timer; the control
client attaches only after `tmux attach` has drawn, so attache-tui's own
terminal is the first client and answers a pane's background-colour
question; colours are also reported with `refresh-client -r` (tmux ≥ 3.5);
no connection is made while the tmux binary and server versions differ.

## Experimental: split across two panes

For a terminal multiplexer or editor that has panes of its own, the TUI can
run as two halves, one per pane:

```sh
attache-tui --rail-only       # the narrow pane: the rail, nothing else
attache-tui --content-only    # the wide pane: the chat page or tmux, no rail
```

The two never talk to each other; tmux carries it. The content half writes
the pid of its `tmux attach` into the global option `@attache_tui_content`,
and the rail treats the client with that pid as its own, so a click is the
same `select-window` / `switch-client -c` the whole TUI sends — and a window
changed from the content half (tmux's own keys) moves the rail's highlight.
The rail alone attaches no client (an invisible one would still count in
tmux's window sizing); its control client starts at once.

Current limits: one pair per tmux server (a second `--content-only` takes the
rail over); each half shows one host, the one `-L`/`-S`/`--host` names; and
local UI toggles stay in their half — Show Terminal / Show Chat from the
rail's menu does not reach the content half (use `Ctrl-] t` or the page's
Terminal button there). Clicking the rail leaves the keyboard in the rail's
pane.

## Development

`./reload.sh` builds and restarts every running copy of this build in place:
each gets `SIGUSR1`, tidies its terminal as quitting does and execs the new
binary in the same tab, keeping its hidden windows, folded sessions, the
windows switched to their terminal and the rail's width (`restart.rs`). A
running `attache-tui` advertises that it can do this with
`~/.local/state/attache/restartable/<pid>`.

## Emoji sequences

alacritty_terminal places every code point on its own, while tmux 3.6 gives
`👍🏽`, `👨‍👩‍👧`, `🇸🇬`, `❤️`, `1️⃣` and the like one two-column cell each; the
disagreement moved the rest of the line and made a click or a selection show
a different picture. `cluster.rs` sits between the parser and the emulator
and folds each sequence into the cell tmux gave it. Its tests hold the widths
measured on tmux 3.6a; `cargo test` runs them.

## Keys that a legacy terminal cannot tell apart

attache-tui asks the outer terminal for the kitty keyboard protocol's first level
(`disambiguate`), so Shift+Enter arrives as itself, and passes it to tmux as
`ESC[13;2u`; tmux hands it on in the pane's own format (`extended-keys`).
Without the request, Shift+Enter can arrive in legacy `ESC[27;2;13~` form
(which crossterm drops) or as a plain CR (which would send the message instead
of inserting a newline). A terminal without the protocol (Terminal.app) ignores
the request and treats Shift+Enter as Enter.

## Cmd keys

A Mac terminal keeps most Cmd keys for itself, and the TUI only hears one
that the terminal has no binding for — and then only under the kitty
protocol: Ghostty 1.4.0 sends an unbound Cmd+A as `ESC[97;9u` to a program
that asked for the protocol, and nothing at all to one that did not (read in
its `src/input/key_encode.zig`). Ghostty binds Cmd+A to its own
`select_all`, which selects the screen's text and tells the program nothing,
so for the chat page's Cmd+A add this to Ghostty's config:

```
keybind = super+a=unbind
```

A shell then gets nothing for Cmd+A, as Terminal.app gives it. Cmd+Left and
Cmd+Right already work without it: Ghostty sends them as Ctrl+A and Ctrl+E,
and Cmd+Backspace as Ctrl+U. Cmd+C and Cmd+V stay Ghostty's; Ctrl+C copies a
selection in the draft. In a terminal view the TUI passes no Cmd key on to
tmux: encoded without the modifier, Cmd+A would type an `a`.
