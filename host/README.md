# attache-host

The host side of Attaché. Clients — primarily `attache-tui`, as well as
mobile and other clients — read agents, projects, tags, GitHub data and
usage through it: one binary, installed by whichever client connects first
(never downgraded), so neither client depends on another having set anything up.

It reads only what the agents write for themselves: Claude Code's session
files and transcripts, Antigravity's (`agy`) transcripts, presence locks and
screen. Nothing else on the host has to be installed or running.

## Commands

Each runs as its own short process, except `follow`, `agents --watch` and
`usage --watch`, which run until the client that started them goes.

| Command | Called by | Does |
|---|---|---|
| `version` | clients | `{"version","protocol","os","arch"}` |
| `setup` / `uninstall` | clients | puts `statusline` into Claude Code's `statusLine` (keeping the old one, which it runs) and the `attache` skill into each agent's skills (0.6.0), or takes them out |
| `agents [--pane %N]` | clients | every agent in tmux, one JSON object a line |
| `agents --watch [--pane %N]` | clients | the same, pushed whenever it changes; with `--pane`, that pane's `screen` too |
| `models <claude\|agy>` | clients | the models that agent offers and the effort levels each takes, from the agent itself (0.5.1) |
| `model <%pane> --set <base64 id> [--effort <level>] [--reread]` | clients | switches the agent in a pane, and says what the agent answered (0.5.1) |
| `conversations <%pane>` | clients | the saved conversations the agent in a pane can go back to, newest first (0.6.2) |
| `resume <%pane> --to <id>` | clients | makes that agent go back to one, and says once it is there (0.6.2) |
| `screen <%pane>` | clients | what Claude has on screen that a client may act on: its input box, a permission menu, a panel, the working line |
| `seen <kind> <conversation>` | clients | the person looked at it: Done becomes Idle |
| `rename <%pane> --name <base64>` | clients | makes the name the pane's title, which the program in it can then no longer change; an empty name gives the title back |
| `follow <claude\|agy> <transcript> [--before <offset>]` | clients | a conversation as rows, then every change |
| `input <%pane> --text <base64> [--enter]` / `--key <name> --if <condition>` | clients | types into an agent, one message at a time per pane, only after reading the screen again itself |
| `usage` | clients | the AI subscriptions' usage (Claude, Antigravity, Grok), refreshed via the local desktop listener (`attache-tui`) on request |
| `usage --watch` | clients | the same, pushed whenever it changes; asks the local desktop listener (`attache-tui`) every 5 minutes |
| `projects` | clients | the saved projects, one JSON object a line |
| `project save [--id <id>] --name <base64> --path <base64> --command <base64>` | clients | keeps a project (a folder and the command to start in it); with `--id`, changes that one |
| `project remove <id>` | clients | forgets it |
| `project open <id> --session <$N>` | clients | a new window in that session, in the folder, running the command in the person's own shell |
| `project draft <@window>` | clients | what saving that window would start from: its name, its folder, how its agent was started |
| `project commands [--set <base64>]` | clients | the person's often-used commands, offered when a project is saved; `--set` replaces the list (one command a line) |
| `folder create --name <base64> --in <base64> --command <base64> --session <$N>` | clients | makes a folder and a window in it running the command (0.6.1; under `projects` below) |
| `split <%pane> [--down] [--shell]` | clients | a new pane beside the pane (below with `--down`), in its folder, running the same agent as a new conversation, or the shell (0.3.52; "Splitting a pane" below) |
| `fork <%pane> [--before <key> \| --through <key>] [--right \| --down \| --window <$N>]` | clients | a copy of the conversation in the pane, opened beside it, below it or as a window (0.6.3; "Forking a conversation" below) |
| `pane open\|list\|say\|wait\|read\|close\|help` | agents | panes an agent opens beside its own, for a command or another agent (0.6.0; "Panes for agents" below) |
| `ask --prompt <text\|-> [--text <text\|-> \| --clipboard] …` | people, other apps | a new window with an agent, asked about something selected elsewhere (0.6.4; "Asking from outside" below); `ask help` has every option |
| `ask choices` | people, other apps | what `--project` and `--agent` can be, for a program that lets the person choose: `{"choices":true,"default_project","projects":[{"id","name","command","agent","agent_label"}],"agents":[{"command","label"}]}`; `agent` is null for a project whose own command cannot be handed a message (0.6.5) |
| `ask take <%pane>` | clients | the words that wait for the draft of that pane's page, given once: `{"taken":true,"pane","text","why","detail"}`, or `false` with `"why":"nothing"` (0.6.4) |
| `show <@window>` | people, other apps | that window in front in the attache-tui looked at last, its terminal brought forward; `{"shown":true,"window"}` or `false` with `why` (0.6.4) |
| `tags` | clients | the window tags there are, and the colours a tag may have |
| `tag save [--id <id>] --name <base64> --color <colour>` | clients | keeps a tag (a name and a colour); with `--id`, changes that one |
| `tag remove <id>` | clients | forgets it and takes it off every window that carries it |
| `tag window <@window> [<id>,…]` | clients | sets the window's tags on its cards (none given: clears them) |
| `cards` | clients | the `cards` line of `agents --watch`, once |
| `restore` | clients | the cards `restore` keeps for each pane (`here` when the card is on a pane of the running tmux) and the report of the last restore |
| `restore record` | clients, tests | one look as `agents --watch` takes it: restores if tmux restarted, else brings the cards up to date, and snapshots the newest resurrect save if it has none |
| `restore resume <card>` | clients | resumes the card's conversation in its pane (`claude --resume`, `agy --conversation=`), only when the agent there has not had a turn, or the pane is a shell |
| `restore order <@window>...` | clients | writes a client's order of windows onto the cards (`rail_order`), so it comes back after a restart; prints `{"ordered":true,"windows":n}` |
| `restore reopen <card> --session <$session>` | clients | opens a card that is on no pane (closed before the restart, or not brought back) as a new window in that session: its folder, tags, title and Files pin, its conversation resumed; prints `{"reopened":true,"card","window","pane","command"}` or `{"reopened":false,"why"}` |
| `icons [--data]` | clients | the pictures the person chose for their projects' folders, one JSON object a line; never looks for one itself |
| `mermaid --source <base64> [--dark] [--scale <1-4>] [--inline]` | clients | draws a Mermaid diagram as a PNG, for a ```` ```mermaid ```` block in a reply |
| `github prs\|issues --path <base64> [--state <state>] [--limit N] [--after <cursor>]` | clients | a page of the pull requests or issues of the GitHub repository that folder belongs to, newest change first |
| `github pr\|issue <number> --path <base64>` | clients | that one, with its description and what was said under it |
| `guard status` | clients | the privacy guard on this host: on, paused, and whether each agent (Claude Code, Codex, agy) is wired up, with what that does and does not cover |
| `guard rules [--set <base64 json>]` | clients | the guard's rules as JSON (`{"rules","errors","path"}`); `--set` replaces them and answers `{"saved":…}` |
| `guard test --text <base64> [--rules <base64 json>]` | clients | what the rules (saved, or the ones given) would find in a text: byte offsets, rule, verdict, and the masked text; records nothing |
| `guard events [--limit N] [--clear]` | clients | what was masked, restored, withheld or let through, newest last; placeholders only, never a value |
| `guard vault [--forget <placeholder>… \| --forget-all]` | clients | the placeholders this host made (without their values), or forgets some |
| `guard reveal <placeholder>…` | clients | the values, for the owner's own screen; refused when an agent's environment is set |
| `guard install \| uninstall <claude\|codex\|agy>` | clients | wires the guard into that agent, or takes it out (see below) |
| `guard pause <minutes>` | clients | stands the guard aside for a while; `0` resumes |
| `guard mask [--json]` / `guard restore [--json \| --sh <text>]` | the Claude Code mod | swaps values for placeholders, or back |
| `guard run --agent <a> [--rules-snapshot <sha256>] --sh <command>` | Codex and agy hooks | puts the values back in its own memory, runs the command, masks its output as it streams; with `--rules-snapshot`, reads the copy of the rules the hook left in the state folder instead of `~/.config` |
| `guard hook <name>` | agents' hooks | one JSON event in, the agent's answer out (`claude-pre`, `claude-post`, `codex-pre`, `codex-post`, `codex-prompt`, `agy-pre`) |
| `statusline claude` | Claude Code | keeps the status line snapshot, draws the old status line |
| `send <file>...` | people, agents | hands files to the phone's inbox (the name `attache-send` was dropped in 0.3.36) |
| `daemon [stop]` | `connect` | the daemon: one per host, on `~/.local/state/attache/daemon.sock` ("The daemon" below); `stop` ends it and prints `{"stopped":true}` or `{"stopped":false,"why"}` |
| `connect` | clients over SSH | joins its stdin and stdout to the daemon, starting it first, or replacing an older build |
| `sftp` | the phone | an SFTP server (version 3) on stdin and stdout, for files on the phone's second connection; ours, so a host's sshd needs no SFTP subsystem (0.5.0; `host/src/sftp.rs`) |
| `storage setup` | the person, in a terminal | asks for the person's own cloud storage (Tencent COS, Cloudflare R2, or anything with an S3 interface), tries it with a small file, and only then saves it (0.5.3; "Cloud storage" below) |
| `storage status` | clients | `{"configured","type","keys","enabled"}`; never the address, the bucket or a key |
| `storage test [--page <file.html>]` / `storage test --clean` | people, agents | times 27.8 MB of noise up and back and removes it; with `--page`, leaves it there and writes a page that times the download on the device it is opened on, until `--clean` |
| `storage give --path <base64>` / `storage done <id>` | the phone | encrypts a file into the storage and answers with a link and the file's key; `done` removes it ("Cloud storage" below) |
| `storage take --name <base64> --size N` / `storage fetch <id>` | the phone | a link the phone may upload an encrypted file to; `fetch` brings it into `/tmp`, decrypted, and removes it from the storage |
| `device list` | people, agents | the devices connected to the daemon now, one JSON array |
| `device logs [--device ID] [-n N] [--follow]` | people, agents | a device's log as kept on this host, the last N lines (200), then with `--follow` each line as it arrives; no `--device`: the one that logged last |
| `device timings [--device ID] [-n N] [--follow]` | people, agents | the interactions a device timed (opening a host, a chat page, sending a message, moving a file), step by step with each step's share, the last N (20) |
| `device call <kind> [--args JSON] [--device ID]` | people, agents | asks a device; prints what it answers, exits with its code (the phone answers `state`, and `logs` with its full log, `{"n":300,"level":"V"}`) |

## What other programs read

Every output is JSON lines. `protocol` (in `version` and in `follow`'s
`hello`) only changes when something is removed or changes meaning; fields
are only ever added within one protocol.

`agents`: `pane`, `pid`, `session`, `window`, `window_index`, `window_name`,
`command`, `path`, `title`, `kind` (`claude`, `agy`, `codex`, `grok`,
`gemini`), `state` (`working`, `needs_you`, `done`, `idle`, `unknown`),
`since`, `conversation`, `transcript`, `cwd`, `model`, `name` (the pane's
title when the person renamed it with `rename`, else null), `topic` (0.3.31:
what the agent calls the conversation, cleaned — Claude's `✳` or spinner
taken off; null for a title that names no work, such as `Claude Code`, the
host's name, a shell's `user@host:folder` or the agent's own command line;
on a renamed pane, what a reset would put back), `label` (0.3.31: the
agent's name for people, `Claude`, `Antigravity`, …), `program` (0.3.49:
what the program in the pane last reported about itself with OSC 7501, the
Program Status Protocol, as tmux keeps it — `state` (`idle`, `working`,
`blocked`, `done`, `error`), `app` (`claude-code`, `antigravity`, …),
`kind` (0.3.53: what a `blocked` program waits for — `permission`,
`question`, `auth`, or any other word, since tmux passes on whatever it is
sent; a client that does not know the word shows plain `blocked`) and
`message`, the last three null when not reported; null when the pane has no
report or tmux keeps none, which is every tmux up to 3.8; `kind` needs a
tmux from 2026-12-14 or later, b5fa845f). `program` is
passed on beside `state` and is not used for it yet (issue #46).

### A window's name

Every client names a window the same way, so every client shows the same
title for it. The pane it is named after is the agent's pane, else the
window's active pane:

1. the pane's name, when the person gave it one (`name` in the `cards`
   line, 0.3.36 — not from tmux);
2. else, with an agent in the window, its `topic`, else its `label`;
3. else the program running in the pane (`#{pane_current_command}`).

A window with an agent in two or more of its panes is named after none of
them (2026-12-12, `docs/split-panes.md`): its name is the repository its
active pane's folder is in, else that folder's name, and each agent is
listed under it by the rule above. No pane of a window is its "main" one.

### Splitting a pane

`split <%pane> [--down] [--shell]` (0.3.52) makes a new pane in the
pane's window, beside it or below it, in its folder
(`#{pane_current_path}`), and answers
`{"split":true,"window":"@N","pane":"%N","command":…}` or
`{"split":false,"why"}`. It copies the pane it is given; there is no main
pane to copy instead.

- With an agent in the pane and no `--shell`, the new pane runs that
  agent the way it was started — the program by its name and every option
  on its command line, read from the kernel argument by argument — minus
  whatever continues, resumes or names a conversation (`--resume`,
  `--continue`, `--session-id`, `--name`, `--fork-session`, a worktree;
  agy's `--conversation`, `-i`; codex's `resume`) and minus a first prompt
  given on the line: a new conversation, not a copy. `command` is that
  line, run as `project open` runs a command (the person's shell, a shell
  left when it ends).
- With `--shell`, or no agent in the pane, the new pane is the shell
  tmux starts, in the same folder; `command` is null.

Which options take a value is a table per agent, read from its `--help`
(`split.rs`); an option the table does not know keeps the word after it
unless that word has a space in it.

The tmux window name is not used, and neither is anything a client works
out of a title itself: what a title means is decided here. Renaming a
window is `rename` on that same pane, and every client offers to give the
title back once it is renamed. A client learns of a rename made elsewhere
from the `cards` line.

### Forking a conversation

`fork <%pane>` (0.6.3) copies the conversation of the Claude in the pane and
opens the copy: `--right` (the default) and `--down` as a pane of the same
window, `--window <$N>` as a window of that session, with the tags of the
window it came from. The pane and its conversation are left alone. The rules
and what was measured are in `docs/fork-conversation.md`.

A copy holds whole turns. `--before <key>` takes the `key` of a `user` row:
every turn before it, and the row's text comes back as `draft`, for the client
to put in the new pane's draft (never into the agent). `--through <key>` takes
any row's: every turn up to the end of the one it is in. With neither, every
finished turn; one still going is left out.

It answers `{"forked":true,"window","pane","conversation","draft","command"}`.
`conversation` is the copy's id, or null when nothing was said before the
message: then a new conversation is opened instead. `draft` is null except
with `--before`. Or `{"forked":false,"why"}`: `no_agent`, `not_supported` (not
Claude), `nothing_said` (no finished turn), `no_such_message`, `not_a_prompt`,
`unfinished` (`--through` a turn still going), or words of tmux's.

The copy is started as the original was, on the model and effort the original
is on now, since another would read none of its prompt cache. Its title is the
original's after `⑂ `, numbered when that is taken.

### Asking from outside

`ask` (0.6.4) is for other apps, run by hand or by a program outside tmux; why
it is as it is and every rule are in
[docs/ask-from-outside.md](../docs/ask-from-outside.md). It prints a sentence,
or with `--json`:

```text
{"opened":true,"name","folder","agent","command","window","pane","prompt","shown"?}
    "prompt"  sending      a process of its own hands it over
              draft        --draft: it waits for the page's draft
              sent, unconfirmed, not_sent (with "why", "detail")    --wait only
{"opened":false,"why","detail"}
    empty, too_long, bad_url, bad_config, no_project, two_projects, no_folder,
    bad_agent, not_supported, no_tag, not_running, failed
```

An agent's line in `agents` has `"words_waiting": true` while words wait for
its page's draft: left there by `--draft`, or because the agent would not take
them. The client showing that page calls `ask take` and puts the text in front
of what is typed there; `why` and `detail` say why it was not sent, when it was
meant to be. A client that does not know the field loses nothing: the words wait.

### Panes for agents

`pane …` (0.6.0) is for an agent working in a pane, which has no mouse for
the TUI's menus: it opens panes beside its own, runs a command or another
agent in them, waits, reads, talks and closes. The text an agent is given
about it is `skill/SKILL.md`; `setup` puts that where Claude Code
(`~/.claude/skills`), Antigravity (`~/.gemini/config/skills`) and Codex
(`~/.codex/skills`) look for skills, for those the machine has, and `pane
help` prints it. `setup` never writes over a skill of that name it did not
write; `skill = false` under `[agents]` in `config.toml` takes it out.

**The agent is never told there is a tmux.** The owner's rule, 2026-12-31. A
pane is `p42`, not `%42`; no answer, refusal or line of the skill names tmux
(the tests hold that); what an agent turns out to need becomes a verb here.

Which pane is asking comes from `$TMUX_PANE`, which everything an agent starts
has. The rules:

```text
open   where: beside the caller; the next ones under the first, all the same
         height, so the caller keeps its half
         no room (under 40 columns or 10 rows each)  → a window of its own
           in the caller's tmux session, with the caller's tags
       never takes the keyboard, and leaves a zoom as it is
       twelve panes at most, whoever opened them    → "too_many"
       --prompt: waits for the agent's input box (60 s), then sends it by
         `input`'s own rules; not on the command line, where
         tmux-resurrect would run the task again after a restart
         "prompt" is "sent", "unconfirmed" or "not_sent" with "why"
say, close   only panes the caller opened           → else "not_yours"
say    not over a draft of the person's             → "draft"
close  not while it works or asks, but for --stop   → "working", "needs_person"
wait   returns when all are done, or as soon as one asks the person
       something; that question is told once, so the next `wait` waits for
       the answer
```

`state` is `working`, `needs_person` (with `asks`, Claude only), `finished`
(a turn has ended since it was last spoken to), `stopped` (idle for 30 s after
that with no turn ended), `idle` (never spoken to), `ended` (a command, with
`exit`), `quit`, `closed`, or `open` for a plain shell. Only Claude and agy
can be given a prompt and waited for: nothing here reads another agent's
state.

An agent cannot answer another's permission question here, on purpose: it
would be granting itself what it was refused.

A command runs under `pane job`, which starts the person's own shell for it,
writes down its exit code and leaves a shell. A line of shell around it would
end with it on Ctrl-C and take the pane along (measured, zsh 5.9). Who opened
what is in `~/.local/state/attache/panes/`, one file a pane, good for as long
as the tmux server lives.

`wait` runs on the notifications `agents --watch` runs on (kqueue), not on a
timer: while nothing happens it starts no process, a safety look once a minute
aside.

`agents --watch`: `{"t":"agents","agents":[…]}` (the rows above) and, with
`--pane`, `{"t":"screen",…}` (what `screen` prints), each sent at once and
then whenever it changed. Without `--pane` (0.3.36, issue #51) also

- `{"t":"cards","panes":[{"pane":"%N","window":"@N","name":…,"tags":[…]}]}`:
  every pane of this tmux server whose card has a name (the person's title
  for it, or null) or whose window has tags; a pane not listed has
  neither. Sent at once and whenever the cards change — a client setting a
  window's tags or renaming a pane, from any client, or a pane opening —
  heard by the cards' folder being written, never by asking on a timer.
- `{"t":"tags","tags":[…],"colors":[…]}`: what `tags` prints, at once and
  whenever the configuration file changes.

These replace the global tmux options `@attache_tags_rev`,
`@attache_window_tags_rev` and `@attache_names_rev`, and the window and
pane options `@attache_tags` and `@attache_renamed`, which clients used
before 0.3.36. The first list watch of 0.3.36 on a server copies what those
options still hold onto the cards and unsets them, with
`@attache_files_dir` and `@attache_order` (the removed Mac app's).

`usage` and `usage --watch`: `{"t":"usage_desktop","state","why"}`
(`state` is `ok`, `not_running` when no desktop listener is running,
`failed` with `why`, or `unsupported` off macOS), and one
`{"t":"usage","provider",…}` per provider whose file holds an answer or a
failure; under `--watch` each is sent again when it changes, in no fixed
order between the two kinds. A `usage` line has `plan`, `source`,
`fetched_at`, `stored_at` and `windows` of `id`, `title`, `group`, `kind`
(`session`, `weekly`, `other`), `used_percent`, `resets_at`,
`window_seconds`, all present only once an ask has succeeded; `error`
(`failed`, `timeout`, `busy`) and `failed_at` when the last ask failed,
beside the last good numbers if there are any. Times are epoch seconds.

`projects`: `id`, `name`, `path` (as written: `~/…` is the home folder
of whoever runs it), `command` (empty for a plain shell), `exists` (the
folder is there now), `folder` (0.3.45: the folder as a full path on
this host, `~` resolved — how `icons` names folders, so a client finds
the project's picture with the same deepest-folder rule; empty for a
relative path), `agent` (0.3.45: the agent the command starts, by its
program — `claude`, `agy`, `codex`, `gemini`, `grok` — or `null` for a
shell or anything else, so a client can draw that agent's badge; a
command that is an alias, `cyolo` for `claude …` (or, since 0.6.5, one
named like an agent, `gemini` for `agy …`), is looked up in the
shell the project opens in, started interactive as `project open` starts
it, and the answer kept for an hour in `shell-aliases.json` in the state
folder, because that shell reads every startup file) and
`agent_label` (its name for people, `Claude`, `Antigravity` …, or `null`). `project save` answers the same object with
`"saved":true`, or `{"saved":false,"why"}`; `remove` answers
`{"removed":true,"id"}`, `open` `{"opened":true,"id","window","pane"}`,
`draft` `{"draft":true,"name","path","command"}`, each with `false` and a
`why` when it did not happen. Opening one twice makes two windows.
`projects` ends with `{"commands":[…]}`, which is also what `project
commands` prints: the commands a client offers in its save form. Opening
never consults it; a project runs the command in its own block. Until the
person has written a list, it is the commands their saved projects run.
That line is always the last, so an answer without it was cut short; it
carries `commands_why` when the list in the file cannot be edited from a
client (written over several lines).
That same line of `projects` has `parents` (0.6.1): the folders the saved
projects are in, the one holding the most first, written with `~`, only
those that are there now; the home folder when no project says otherwise.
It is where a client offers to make a new folder.

`folder create` (0.6.1) makes the folder `--name` inside the folder `--in`
(a full path or `~/…`) and a window in it, named after it and selected,
running the command as `project open` does (empty: a plain shell). It
answers `{"created":true,"path","window","pane"}` or
`{"created":false,"why"}`, and it is all or nothing: a name that is taken,
by a folder or by anything else, is refused and what is there is not
touched; `--in` has to exist already, since a slip in it would otherwise
leave a wrong branch of folders behind; and when tmux makes no window the
folder is taken away again. Nothing is saved as a project.

`icons` (0.3.29): one line per `[[icon]]` of the file below, in its
order — `folder` (a full path, `~` expanded, no trailing slash) and one of
`image` (a full path to a PNG, JPEG, GIF or WebP file of at most 1 MiB),
`emoji` or `letters` (one or two characters), with `colour` (`#rrggbb`)
beside letters or alone (recolouring the letters a client works out) —
then `{"icons":N}`. An entry that cannot be used comes with `why` and no
kind; a client skips it. A client draws the entry of the deepest folder
holding a window's folder, and its own letters where there is none. With
`--data` each image's bytes come along as `data` (base64), for a client
that cannot open this host's files. Nothing here looks for an icon in a
repository: which picture a project gets is the person's choice, and
`docs/project-icons.md` tells whoever fills the file in how to find one.

`tags`: one line, `{"tags":[{"id","name","color"},…],"colors":[…]}`, the
tags in the file's order and the colour names (`gray`, `red`, `orange`,
`yellow`, `green`, `teal`, `blue`, `purple`, `pink`; a colour written in
the file that is not one of them reads as `gray`). `tag save` answers the
tag with `"saved":true`, or `{"saved":false,"why"}` — a name another tag
already has (letter case aside) is refused. `tag remove` answers
`{"removed":true,"id","windows"}`, `windows` being how many windows it
was taken off. Which window carries which tag is on the cards (0.3.36):
`tag window @N <ids>` writes it on every card of the window, a pane split
off later takes its window's tags, and the `cards` line reads it back. It
goes when the window goes, and survives a restart of tmux with the cards.
`tag window` answers `{"set":true,"window","tags"}` or
`{"set":false,"why"}`.

Nothing in it is worked out or asked here. AIUsageKit
(github.com/XueshiQiao/AIUsageKit) asks each provider's own CLI and keeps
the answers in `~/Library/Caches/AIUsageKit/v1/`; a local desktop listener
running inside the user's macOS desktop login session (such as `attache-tui`)
does the asking on request: `usage` calls `usage.refresh` over the Unix
socket `~/.local/state/attache/desktop.sock` (one line of JSON each way)
and passes the files on. An SSH-side `attache-host` cannot ask itself,
because Claude keeps its login in the macOS login keychain and a process
that came in over SSH cannot read it (XueshiQiao/Attache#39). Usage is the
one thing remote clients rely on a desktop-session listener for; their core
never depends on it.

`screen`: `pane`, `kind`, `prompt` (Claude's input box is showing),
`approval` (`subject`, `question`, `options` of `number`, `label`, `risk`,
and `fingerprint`, a hash of the whole dialog, the command included),
`panel` (its last rows) and `panel_fingerprint`, `question` (an
`AskUserQuestion`: `header`, `question`, `tabs` of `title`, `answered` when
several are asked, `multi`, `review` with `answers` of `question`, `answer`
on the last tab — from Claude Code 2.1.340 on, whose form 0.3.51 reads
(`Ask · <header>`, no "Chat about this"), that `question` is the tab's
title, all that form's last tab shows — `options` of `number`, `label`, `description`, `typed`,
`checked`, plus `cursor` (an option's number, 0 for Submit), `submit_row`,
and `fingerprint`, which leaves the cursor and the hint line out), `activity` (`verb`, `detail`),
and `suggestion` (0.3.32): the next message Claude suggests, drawn faint in
its idle one-row input box after a turn (Tab or → takes it there), or null.
It is read from a second, styled capture made only when the plain one shows
the idle box with text in it, and only when every visible character after
`❯` is faint, so what the person typed is never offered back; an empty
session's `Try "…"` placeholder is not one. A client offers it in its own
composer and sends nothing to the pane for it — a Tab there would toggle
thinking.
Claude's screen is read whole. On agy's only `activity` is (0.3.26): its
spinner line, `⣯  0/3 steps · Running command... 13s`, as verb `Running
command…` and detail `0/3 steps · 13s`; the rows of the plan under it are
cut to the pane's width and to six, so they come from `follow`'s `plan`.
On any other agent all of them are empty.
agy's `state` comes from its screen alone. Since 0.3.48 an agy whose turn
ended with a command still running in the background — no spinner, the
prompt empty, and a row ending in `running` in the strip under the input
box (`  ● [00:41:43] '/path… running`) — is `working`, not `idle`: when
the command finishes agy takes the turn up again by itself (measured on
1.5.27). A row that says the task completed does not count.
Claude's `state` comes from the `status` in its session file
(`~/.claude/sessions/<pid>.json`): `busy` is `working`, `waiting` is
`needs_you`, `idle` is `idle` (or `done` until seen), and since 0.3.50
`shell` — written by Claude Code 2.1.341 when the turn has ended with a
background shell still running, "1 shell still running" under the reply —
is `working` too, for the same reason as agy's: Claude is told when the
shell finishes and goes on by itself. Claude's own OSC 7501 report says
`done` at that moment. Any other value is `unknown`.

`rename` sets the pane's `allow-set-title` off and its title, every `#`
doubled because `select-pane -T` expands formats and `#(…)` in a format
runs a command, and writes the name on the pane's card; a reset puts back
Claude's own title (its transcript's last `ai-title`) or an empty one,
unsets `allow-set-title` and takes the name off the card. tmux tells no
client that a pane's title changed; the `cards` line does. It prints `{"renamed":true,"pane","name"}` or
`{"renamed":false,"why"}`.

`input` prints `{"sent":true}` or `{"sent":false,"why":…}`. **No key and no
message is sent on the strength of what a client was shown**: a key
names the screen it is for, `--if approval:<fingerprint>` (a digit, that
very menu), `--if panel` (arrows, Tab, Esc) or `--if panel:<fingerprint>`
(those and Enter, which chooses, on that very panel), or `--if working`
(Esc, while the working line is up and Claude's session file says busy).
`--choose <n|submit> --if question:<fingerprint>` answers a question (or,
in a multiple choice, ticks answer `n`; `submit` is its Submit row): the
cursor is moved there with arrows, the screen read again, and Enter
pressed only if the cursor arrived on that very question; answers that
need typing are refused (`typed_answer`).
A message needs an agent in the pane and, for Claude, its input box with
no menu or panel over it, checked again before its Enter. All of it is read
holding the pane, just before anything is pressed, after leaving copy mode
(a key sent into copy mode is a copy-mode key). A key in the wrong place can cost a session its
prompt cache: an Esc on the idle prompt is half of the two that open the
rewind menu, a Tab there turns thinking on or off, and a message typed into
a picker ends with an Enter that chooses something. `why` is `question`,
`panel`, `no_prompt`, `no_agent`, `enter_withheld` (the text went in, its
Enter did not), `question_gone`, `question_changed`, `no_such_option`,
`panel_closed`, `panel_changed`, `not_working`, `not_claude`, `busy` or
`tmux`.

A draft taller than the rows Claude gives its box scrolls inside it, and the
`❯` goes out of sight (3 rows in a pane of 17, 7 in one of 24; Claude Code
2.1.358). The box is then known by its upper rule, `─── ↑ 1 more ───`; until
0.5.2 it was not, so a message of a few lines sent to a phone-sized pane came
back `enter_withheld`, and the screen read as a panel. Before its Enter the
screen is looked at for up to 1.5 s, unless a menu or a question is up, which
withholds it at once. After `enter_withheld` the text is in Claude's own box:
the same message sent again is not put in a second time when the box still
holds it, only sent.

**A client clears its own draft only on `{"sent":true}`.** On any other
`why`, or no answer at all, the person's text stays where they typed it. No
answer is not "not sent": the command may have run before the link went.

Protocol 2 (attache-host 0.2.0) removed `--key` without `--if`.

`models` prints one line, kept for six hours per version of the agent:

```text
{"kind","scope":"session"|"default","models":[{"id","label","about","efforts":[…],"older"}]}
{"kind","models":null,"why":"not_installed"|"no_answer"}
```

`scope` is what a switch changes: `session` for Claude; `default` for agy,
which saves every choice as the default of its new sessions and has no other
way. `efforts` is in order, least first, and empty for a model without any.
`older` is Claude's "More models".

`model` prints `{"set":true,"said"}` once the agent itself has said it is on
that model, else `{"set":false,"why","said"}` with nothing changed. Claude is
switched through its picker and the picker's `s`, **never by typing `/model
<name>`, which also changes the default of every new session**. While the
conversation is in the current model's cache Claude asks first; then `why` is
`reread`, `said` is its question, the picker is closed again, and the same
command with `--reread` agrees to it. The other reasons: `working`, `draft`
(text of the person's in the agent's own box), `question`, `panel`,
`no_prompt`, `no_agent`, `not_supported`, `no_such_model`, `no_such_effort`,
`no_session_key` (Claude Code before 2.1.257, or the key bound elsewhere),
`no_picker`, `picker_changed`, `refused` (`said` has its words),
`unconfirmed` (it may have switched), `enter_withheld`, `busy`, `tmux`.

`conversations` prints one line, for the folder the pane's agent is in:

```text
{"kind","conversations":[{"id","title","at","branch","here","open":{"pane","window"}|null}]}
{"conversations":null,"why":"no_agent"|"not_supported"|"not_installed"|"no_answer"}
```

The list is the one the agent's own `/resume` opens on. For Claude, the
transcripts of that project's folder without those of `claude -p`, the SDK and
`/loop`, which its list leaves out too, nor those with nothing but commands in
them; at most 300. For agy, the conversations a person typed in from that
folder that `agy conversations list` still has. `title` is the name the person
gave, else the agent's, else the last thing said, else the first; `at` is when
it last moved, epoch seconds; `branch` is null for agy. `here` is the one this
pane is on, and `open` says where another agent is on it: a client goes there
rather than have two agents in one conversation, which do not see each other's
work.

`resume` types `/resume <id>` into the agent's own input box and prints
`{"resumed":true}` once the agent's own record says it is on that conversation
(Claude's session file, agy's presence lock), else
`{"resumed":false,"why","said"}`. **It opens no picker and presses no key but
the Enter after its own command**, checked to be alone in the box. The
reasons: `asks` (Claude asks first whether a long conversation, left for long,
is worth resuming; the question is left on its screen, a `panel` for a client
to show), `open` (another agent is on it), `no_such_conversation`, `working`,
`draft`, `question`, `panel`, `no_prompt`, `no_agent`, `not_supported`,
`refused` (`said` has its words), `unconfirmed` (not there after 30 s),
`enter_withheld`, `busy`, `tmux`.

**A `/resume` that worked is written down nowhere**: Claude puts one that was
cancelled or refused in the transcript, and nothing about one that succeeded
in either conversation. A client that waits for a sent command to appear there
lets go of it when the pane's `transcript` changes.

`follow`'s `status` has a switch at once: Claude writes it into its
transcript. agy's `model` there is the conversation's own, from its last step;
until 0.5.1 it was the setting all agy sessions share.

`follow`:

```text
{"t":"waiting"}                        the file does not exist yet
{"t":"hello","protocol":2,"kind":…,"path":…,"start":<offset>,"earlier":<bool>}
{"t":"items","from":<n>,"items":[…]}   rows n.. replaced by these
{"t":"status",…}                       what the header shows, when it changed
{"t":"plan","steps":[…]}               the running turn's plan, when it changed
{"t":"switched","path":…}              the conversation moved to another file
```

`plan` (0.3.26): `steps` of `title` and `status`, the agent's own word —
agy's are `pending`, `in_progress` (several at once when it works on them
in parallel), `done`, `skipped` and `failed`. It is agy's latest
`update_steps` since the person last spoke, sent once after `hello` (empty
when there is none) and again whenever it changes; a message from the
person empties it. agy draws its plan only while the turn runs, so a
client shows it with the working indicator and not after. Claude's
conversations have none yet.

Rows: `user` (`text`, `queued`), `agent` (`text`), `narration` (`text`),
`thinking` (`text`), `tool` (`name`, `summary`, `detail`, `result`,
`error`, `diff` as `[kind, text]` pairs), `output` (`text`, `error`, `raw`),
`note` (`text`); each has a `key` that stays the same across rereads. Where a
copy goes on by itself (`fork`, or Claude's own `/branch`) there is a `note`
with `conversation`, the id of the one it was copied from (0.6.3).
A `user` row also carries, where the transcript says (0.3.27), `at`, when
it was sent; `previous_at`, when the conversation last moved before it —
the previous turn's last record, so the time from a message's `at` to the
next unqueued message's `previous_at` is how long the agent took to answer
it; and, for Claude only, `cache_expired`, whether the last main-thread
request was longer ago than the cache lifetime it wrote — the message paid
to write the whole conversation again. All are epoch seconds or a bool,
and absent when unknown. `status` carries `last_at`, the latest record's
time: the end of the last turn, once the agent is done. Only what the
person and the agent wrote counts (0.3.28): what Claude Code writes while
nobody is there — the away summary a few minutes later, an idle
compaction an hour later — does not end the turn.

Also on a `user` row: `number`, which of the person's messages it is in
the file, from 1 — counted from the file's start even when the window read
begins later (each `follow` reads the earlier part once, only the lines
that can hold a message); and `previous_turn`, what the turn before it
cost and took, on a message sent outside a turn. A turn runs from such a
message to the next; a queued message is answered inside one and carries
none. `status` carries the running (or last) turn as `turn`. Both are
`{requests, input, cache_read, cache_write, cache_lost, output, thinking,
timed_output, model_ms, tools, tools_failed, files, added, removed,
interrupted, cost_usd, reply_model}`: `input` is everything sent, summed over the requests
(fresh, cache read and cache written — each request sends the whole
conversation again); `cache_lost` (0.3.41) is how many of the requests
found the prompt cache gone: since 0.3.47, a request that read nothing
from the cache though the request before it on the same model read from
it, within an hour of that request and with no compaction between. A
request that reads part of its prompt back proves the cache alive — what
it did not read is content that changed (Claude Code dropping thinking or
changing account, agy inserting a system message) — and is not counted.
Each model has a cache of its own, and agy's Orchestrator mode alternates
two in one conversation (`docs/agy-orchestrator-models.md`). The
conversation's first request is never one, nor is a request right after
one that read nothing. The summed share cached cannot say this: one
request that sent everything again hides among sixty that hit;
`reply_model` (0.3.46) is the model of the turn's last step that wrote
text for the person, absent when none did or the transcript does not say;
`output` includes `thinking`; `model_ms` is the
requests' time from going out to their last record, and `timed_output`
the output of those requests, so their ratio is a rate that includes the
wait for the first token and excludes running tools. Claude's replies are
matched to their request by `requestRef`, and a reply's records, which
repeat its usage, count once. agy writes no time a request went out, so
its turns have no `model_ms`, and no cache writes or thinking.
`cost_usd` prices each request at list price with LiteLLM's table — the
one ccusage and CCSwitcher use, so the three agree — by CCSwitcher's rules
(exact model id, else the longest prefix; one-hour cache writes at their
own rate, else twice the input price; the over-200k rate past 200,000
tokens of a kind in one request; fast mode's multiplier). The Claude rows
are a snapshot in `prices/claude.json`, compiled in, so pricing never needs
the network (`prices/fetch.sh` refreshes it before a release), and the host
keeps a newer copy that wins model by model: opening a Claude conversation
(`follow`) fetches the table again in the background when the copy was last
confirmed over a day ago — a conditional GET with the last `ETag`, at most
one try an hour, one fetch at a time under a lock in
`~/.local/state/attache/prices/` — and a copy confirmed within 30 days is
used. Nothing fetches on a timer, and an unreachable GitHub only leaves the
compiled prices in use. `attache-host prices` says which table is in use;
`attache-host prices update` fetches now. `cost_usd` is null when no
request's model is in the table, and for agy, which is not Claude.
`narration` (0.3.17) is a line the agent wrote to the person along the way
that Claude Code files as a thinking block; a client shows it like `agent`,
not folded with the work. Claude Code keeps its real thinking empty, so a
Claude conversation has no `thinking` rows; agy's do.

`mermaid`: one line, `{"mermaid":true,"width","height","scale","path"}`
or `{"mermaid":false,"why"}`. `path` is a PNG under this program's state
folder (`mermaid/`, kept a week), for a client that fetches files from the
host; with `--inline` the line carries `"png"` (base64) in its place and
nothing is written. `width` and `height` are in points, and the PNG is
`scale` times that in pixels (2 unless asked), on a transparent ground.
A refusal is about the source — it cannot be drawn, now or later — so a
client keeps it and leaves the block as code; no line at all (ssh dropped,
an attache-host from before 0.3.15) says nothing about the source and is
asked again. The text is drawn with one font of the host's own: PingFang, else
Hiragino Sans GB, STHeiti or Noto Sans CJK, else a Latin font
(`src/mermaid.rs`); a host with none of them is refused. Pixels
and not SVG because merman's SVG needs CSS applied to draw, and neither
client may use a web view for it.

`github`: the pull requests and issues of the repository a folder (a
window's, usually) belongs to on GitHub. Each run starts one `gh`,
GitHub's own CLI, by its full path, in that folder — `gh api graphql`, so
which repository the folder means (its remotes, `gh repo set-default`) and
whose login reads it are gh's to say, and a private repository works
wherever `gh` does. One run is one request to GitHub and at most 25
seconds. There is no `--watch` and a client must not build one: it asks
when the person opens the list, changes the filter, asks for more or asks
again — never on a timer.

```text
{"t":"repo","name":"owner/repo","url":…,"open_prs":<n>,"open_issues":<n>}
{"t":"pr",…} or {"t":"issue",…}        one a row, newest change first
{"t":"end","more":<bool>,"cursor":…}   always the last line
```

A row: `number`, `title`, `state`, `author`, `created_at`, `updated_at`
(epoch seconds), `url`, `labels` of `name`, `color` (six hex digits,
GitHub's own) and `comments` (how many). A `pr` has `state` `open`,
`closed` or `merged`, and `draft`, `head`, `base` (branch names), `review`
(`approved`, `changes_requested`, `review_required` or null), `checks`
(`success`, `failure`, `pending`, `error`, `expected` or null: the last
commit's checks rolled into one), `additions`, `deletions`,
`changed_files`. An `issue` has `state` `open` or `closed`, `reason`
(`completed`, `not_planned`, `duplicate`, `reopened` or null) and
`assignees`. Anything GitHub left out is null — a deleted account has no
`author` — and the row is still there.

`--state` is `open` (when left out), `closed`, `all`, and for pull
requests `merged`; `--limit` is 1 to 100 rows, 30 when left out (GitHub's
most for one request is 100, and on a large repository 50 pull requests
with their checks took 4 to 6 seconds, 30 about 2.5; measured 2026-11-30).
When `more` is true, the same command with `--after <cursor>` gives the
rows after these. The `repo` line's two counts are of everything open,
whatever the filter, so a client can label both of its lists from either
answer.

`github pr <number>` and `github issue <number>`: the `repo` line, the row
again with `body` (Markdown, as written) and for a pull request `mergeable`
(`mergeable`, `conflicting`, `unknown`), then what was said, oldest first:
`{"t":"comment","kind","author","created_at","body","url"}`, `kind` being
`comment` or `review`, a review also carrying `review` (`approved`,
`changes_requested`, `commented`, `dismissed`). A review with no words that
only wraps comments on lines of code is left out; those comments are not
read. Then `{"t":"end","more"}`, `more` when GitHub has more than the first
100 comments or 50 reviews.

When there is nothing to give, the one line is
`{"t":"error","why","detail"}` and the exit status 1: `no_gh` (gh is not
installed on this host), `not_logged_in` (`gh auth login` has not been run
there), `no_repo` (the folder is in no repository, or in one GitHub does not
host or this login cannot see), `no_folder`, `not_found` (no such number),
`network`, `timeout`, or `failed`; `detail` is gh's own words. An
attache-host from before 0.3.24 prints its usage on stderr and nothing else.
`ATTACHE_GH` names another `gh` (a test's stand-in).

## The daemon

0.4.0. One `attache-host daemon` per host, listening on
`~/.local/state/attache/daemon.sock` (0600, peers checked to be this user),
holding `daemon.lock` (flock) for as long as it runs. A client reaches it
by running `attache-host connect` on an SSH channel; `connect` starts it
when there is none (under `daemon-start.lock`, so clients arriving
together start one), and asks an older build to stop first (newer
version, or the same version from a newer file). Why, and what comes
next: `docs/phone-connection.md`.

### Frames

```
u32 length (big-endian, of what follows, 5 .. 1 MiB) · u8 kind · u32 stream · bytes
kind 1: control, the bytes are one JSON object with "op"
kind 2: data, the bytes as they are
```

Stream 0 is the connection itself. A client picks its own stream numbers
below 2^31; the daemon's own (calls to a device) have the high bit set.
Anything that is not a frame, a control frame that is not JSON, or a
protocol rule broken below ends the connection with `bye {why, protocol}`.

### Saying hello

The daemon speaks first: `hello {protocol: [oldest, newest], instance,
pid, cli_protocol, version, modified_ns, inode}`. `instance` changes
every time a daemon starts: a client seeing a new one subscribes again.
The client answers `hello {protocol: [oldest, newest], device?}` before
anything but `ping`; no revision in common is `bye {why: "protocol"}`.
`device: {id, name, app}` makes the connection a device (an id of
letters, digits, `-` and `_`, at most 64; anything else is a bye).

### Commands as streams

```
open {args, bulk?}   on N: runs `attache-host <args>` as the daemon's child, cwd
                     HOME, without the agents' environment marks
                     data on N: its stdout, in pieces of at most 16 KB
                     exit {code | signal | why, stderr?} on N: it ended
                     (stderr: the last 4 KB)
cancel               on N: closes the child's stdin (every watch ends on that)
                     and sends its process group SIGTERM; exit still comes
```

Refused with an `exit {why}` and nothing run: `daemon` and `connect`, no
command, args that are not strings, a 65th stream, `guard reveal` on a
connection whose `connect` ran inside an agent (it says so with `origin
{agent}`). Output goes out urgent first (hello, pong, bye, calls to a
device), then streams that are not `bulk` in turn, then bulk ones in turn,
a stream holding at most 256 KB before its command waits.

### Kinds: posts, subscriptions, calls

```
post {kind, body}            on 0; passed on as post {kind, from, at, body}
                             (from: the device's id, else null; at: ms)
subscribe {kinds, device?}   on 0; kinds a list, or anything else for every kind;
                             replaces the one before; a subscriber more than
                             256 KB behind misses posts
call {to?, kind, args?}      on N; to the device named, else the one that
                             connected last; no device: exit {why: "no device"}
devices                      on 0; answered devices {list: [{id, name, app, since}]}
```

A device gets a call as `call {kind, args}` on a stream of the daemon's
(≥ 2^31), answers with data on it and then `exit {code | why}`, and gets
`cancel` on it when the caller cancels or goes. The caller sees the
answer on N; the device going ends N with `exit {why: "the device
left"}`. A device's data on a stream no call waits on is let go.

What the host keeps: `log` posts from a device, `{lines: [{t, l, tag,
msg}]}` (t in ms, l a level letter), appended to
`~/.local/state/attache/devices/<id>/log` as `MM-DD HH:MM:SS.mmm L tag:
msg` in this host's time, moved to `log.1` at 8 MB; and `timing` posts,
`{flows: [{name, label?, start, outcome, total_ms, steps: [{step, ms}],
attrs?}]}`, one flow a line in `devices/<id>/timing.jsonl`, moved aside
the same way. The phone sends only its warnings and errors as `log`; the
rest of its log it keeps, for `device call logs`.

## Cloud storage

Optional: the person's own storage, for files too big for a slow relay
between the phone and this machine. One kind, `s3`, since the services answer
Amazon's interface; every object is under `files/` in the bucket.

```toml
[storage]                       # ~/.config/attache/config.toml
type = "s3"
endpoint = "https://s3.example.com"
region = "auto"
bucket = "my-files"
path_style = false              # true for a server with no name per bucket
enabled = true                  # false: off, without forgetting it
min_size_mb = 5                 # smaller files go over SSH
```

A file on its way to the phone, then one from it:

```
give --path …   {"via":"ssh","why":"off|small|too big|no file|settings"}   the phone uses SSH, or
                {"via":"storage","size"} · {"sent"}… · {"ready":{"id","url","key","size","chunk"}} or {"failed"}
done <id>       {"done":true}

take --name … --size N   {"via":"ssh","why"} or {"via":"storage","id","url","key","chunk"}
fetch <id>      {"path","bytes"} or {"failed"}
```

What is in the storage is encrypted with a key made for that one file, which
travels only over SSH: AES-256-GCM in pieces of `chunk` bytes (1 MiB), each
followed by its 16-byte tag; the nonce is one byte that is 1 on the last
piece, seven zeros, and the piece's number (big-endian, from 0). A transfer
nobody finished is removed by the next one that ends, once it is 13 hours old.
A link works for 12 hours from when the phone comes for the file, however long
the file waited to be fetched.

The two keys are in `storage/keys.json` in the state folder (0600), not in
config.toml, which is meant for a dotfiles repository. The phone never gets
them: it is given links to one object that stop working by themselves
(presigned URLs, Signature Version 4). Requests go through the system's curl
with the link on its stdin. No command prints an address, a bucket, a key or
a link, and an error gives only the service's error code: on COS and R2 the
address and the bucket carry the account's number, and the output often lands
in an agent's conversation.

## Files

Under `~/.local/state/attache/` (`$XDG_STATE_HOME/attache`):
`claude/<session>/status.json` (status line snapshot),
`<kind>/<conversation>/seen.json`, `claude/context-windows.json`,
`claude/statusline.json` (the status line `setup` replaced), and lock files.
`send` keeps `outbox.queue` in the state folder (until 0.3.36
`~/.local/share/attache/outbox.queue`, which the phone still drains). `usage` reads, never writes, AIUsageKit's
`~/Library/Caches/AIUsageKit/v1/`, and logs to `usage/usage.log` under the
state folder: every watch's start and end with where it came from, and
every call to the desktop listener with each provider's answer, errors word for
word.

Everything the person writes is in one file per machine,
`~/.config/attache/config.toml` (0.3.35, issue #51), beside the Mac app's and the
TUI's settings; every program that writes it takes the lock
`config.lock` in the state folder and changes only its own lines. Until
0.3.34 tags, projects and icons had files of their own
(`attache-tags.toml`, `attache-projects.toml`, `attache-icons.toml`, and
from 0.3.9/0.3.10 `attache-workspaces.toml` with `[[workspace]]` blocks).
The first read moves each one in, once: its tables at the end of the file
under a `# ---- moved here from … ----` line, its top-level keys (the
projects' `commands`) above the file's first table, a key the file already
has kept as a comment. The older file is then removed — only the link,
when it was a link into a dotfiles folder — and its digest is kept under
`config-moved/` in the state folder, so the same file put back is removed
without being added twice. The merged file is made at least as private as
the most private file it took in. The icon pictures' folder, `~/.config/attache-icons/`,
moves to `~/.config/attache/icons/` at the same time, and every `image`
that named it is rewritten to the new place.

Projects are the person's own and live with their settings, not here: one
`[[project]]` block each (`id`, `name`, `path`, `command`), and above the
first table `commands = ["cyolo", …]`. It is theirs to edit by hand: this program
rewrites only the values of those four keys in the block it is changing,
writes through a link to the file it points at, and a block written
without an `id` works as it is.

Window tags too: one `[[tag]]` block each
(`id`, `name`, `color`), rewritten the same way — only those three keys'
values in the block being changed, through a link to the file it points
at. A block written without an `id` works under one worked out from its
name.

Project icons are the person's as well, and this program only reads
them: one `[[icon]]` block each (`folder`,
then `image`, `emoji` or `letters`, and `colour`), written by hand or by an
agent following `docs/project-icons.md`.

The privacy guard's rules are the person's too: the `[guard]` tables of
the same file (`enabled`, `paused_until`, `allow = [...]` under `[guard]`,
`[guard.detect]` switches, `[[guard.word]]` and `[[guard.pattern]]`
blocks), read on every run, so an edit applies to the next row an agent
stores. Only those tables are parsed, so a mistake made by hand elsewhere
in the file does not stop the guard. Saving from a client rewrites the
guard's tables, comments inside them included, where they were; nothing
else in the file moves. Until 0.3.35 they were `~/.config/attache-guard.toml`,
moved in like the others; one that does not parse as rules is left where it
is and still read, so its error is what the guard reports. The real values live only under
`guard/` in the state folder, mode 0700: `key` (this host's HMAC key; a
placeholder is `⟦<kind>:<6+ hex>⟧` of the value), `vault.json`
(placeholder → value) and `events.jsonl` (placeholders only), all 0600.
Not the Keychain: its access list names the binary, which every upgrade
replaces, so each upgrade would raise a dialog in front of whichever agent
ran first — on a host over SSH, one nobody can answer.

How each agent is wired (Claude Code 2.1.325, Codex 0.164 and agy 1.5.9): Claude Code gets a mod (`guard-mod/`, embedded in this
binary, written to `claude-guard/` in the state folder — moved there from
`~/.local/share/attache/claude-guard/` by the first `setup` of 0.3.36 — and named in
`env.CLAUDE_CODE_PLUGIN_DIRS` of `~/.claude/settings.json`) that masks the
prompt, every stored row and every tool result (whose structured record a
row hook cannot reach — it kept a raw value in the first experiment), and
puts real values back into tool arguments; the transcript then holds
placeholders only. Codex and agy can rewrite a command but not its output
(Codex answers only with a block; agy parses `overwriteResult` and ignores
it), so their commands are wrapped in `guard run`. Codex accepts a rewrite
only with `permissionDecision: allow`, but runs its own approval on the
rewritten command afterwards; commands are wrapped where Codex asks no
approval, or where one carries a placeholder. Codex's own session file
keeps output that was not wrapped; agy's prompts have no hook at all.

agy started with `--sandbox` runs each command under a macOS sandbox
profile that denies every read under `~/.config` but a fixed few agy names
itself (`~/.config/bat`, measured on agy 1.5.14, 2026-11-23), while its hooks
run outside it. So `guard run` inside could not read the rules and refused
every command. The agy hook now writes the rules it read to
`<state>/guard/rules-<sha256>.json` (0600, beside the vault, which the
sandbox can read) and names the digest in the wrapper; `guard run` refuses a
copy that is missing or no longer hashes to that name, since the sandbox
lets the model's commands write the home folder. Only the digest is in the
command the model sees, never the rules' words. The eight most recently
used copies are kept. A command is left unwrapped only when it is exactly
the wrapper the hook would write — the wrapper, then one quoted word, and
nothing after it; anything else (a command chained after a wrapper, a
wrapper naming another copy) is wrapped again, for Codex too.

Restoring after a restart (`restore`, issue #49) keeps its own files
under `restore/` in the state folder, and only reads tmux-resurrect's:

- `restore/cards.json`: a card per pane, `{"version":1,"restored":<server>,
  "last_restore":{…},"cards":[…]}`. A card is `id`, the `server`
  (`#{start_time}-#{pid}`) and `pane` it is on while that server lives, the
  server's `socket` (`#{socket_path}`, 0.3.39), its `session`, `window_index`, `pane_index`, `path` and `command`, the
  `agent` (`kind`, `pid`, `conversation`), and what the person set: `name`
  (a renamed title), `tags` (with `tags_at`, when they were set), and a
  client's order of windows (`rail_order`, a number shared by a window's
  panes; `restore` lists this server's windows by it as `order`). Keys this
  version does not know are kept as they are, so later versions can add
  their own. A card of an earlier server that no restore matched is
  `orphaned` (with `orphan_reason`, and `command_line` when it had a line
  in the save) and kept two weeks, for `restore reopen`; a matched one
  carries `restored_from` and, until its conversation is resumed or the
  pane's own agent has had a turn, `resume_pending`.
- `restore/saves/<resurrect save>.json`: which line of that save was which
  card, written by `agents --watch` two seconds after resurrect's folder
  last changed, and only for lines whose place and folder agree with
  `list-panes` then.

After a restart (the running server is not the cards' server, on the same
socket: a server on another socket, `tmux -L work` or a test's, is a
different server whose cards no restore touches — issue #54), the first
look after the rebuild — the pane list the same for 5 s and as many panes
as the save has lines, or the server 30 s old (issue #55) — takes the last save written before the server's `#{start_time}` —
not `last`, which moves on with each later save — pairs line k with the
k-th pane the new server made (resurrect rebuilds in the save's order),
and line k with a card (its snapshot, else the one card that was at that
place). A card is put back only when its folder and program agree with
the line's and the pane's folder with the line's: the card moves to the
new pane, taking its tags and name with it, and a name is put back as the
pane's title. Nothing is written into tmux options.
resurrect's folder is its `@resurrect-dir` (with `~`, `$HOME` and
`$HOSTNAME` expanded as resurrect does), else `~/.tmux/resurrect` when it
exists, else `$XDG_DATA_HOME/tmux/resurrect`.

Processes never talk to each other, only through these files: each is
replaced by rename, never edited in place, and every read-modify-write takes
a `flock`.

## Building and testing

```sh
./build-all.sh   # dist/{darwin-arm64,darwin-x86_64}/attache-host
cargo test
```

The tests that need tmux start their own server with `-L` on every command
and never touch your default server. `ATTACHE_TMUX` (another tmux binary) and
`ATTACHE_TMUX_SOCKET` (`-L <name>`) are how they point this program at it:
tmux finds its server by user id, not by `HOME`.
