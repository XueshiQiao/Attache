# What agents send with OSC 7501, and what tmux keeps

Measured 2026-12-10 on macOS, with Claude Code 2.1.341 and Antigravity CLI
1.5.27, against tmux `next-3.9` (built from master). Issue #46 is the
plan this belongs to.

## In one paragraph

Both agents report their state with OSC 7501, the Program Status Protocol
(Mitchell Hashimoto, revision 0.4, 2026-10-10). The report carries more
than tmux kept: tmux kept `state`, `app` and `msg` for one record per
pane, and dropped `kind`, which is the field that tells "waiting for your
approval" (`permission`) from "waiting for your answer" (`question`).
Both agents send `kind`, every time they block. Neither sends `progress`,
`title` or `id`. tmux keeps `kind` too since 2026-12-14 (b5fa845f, from
our tmux/tmux#6000), as `#{pane_program_kind}`; attache-host 0.3.49 passes
on what tmux keeps (`program` on each agent), and 0.3.53 adds `kind`.

## The protocol, briefly

A program writes `ESC ] 7501 ; key=value : key=value … ST`. Keys:

| Key | Values | Meaning |
|---|---|---|
| `state` | `idle`, `working`, `blocked`, `done`, `error`, `clear` | Required. `clear` removes the record. |
| `kind` | `permission`, `question`, `auth` | With `blocked`: what it waits for. |
| `progress` | 0–100 | With `working`/`blocked`; absent means indeterminate. |
| `app` | `[A-Za-z0-9_.+-]{1,32}` | Stable program id: `claude-code`, `antigravity`. |
| `msg` | base64 of one line of UTF-8 | What the record is doing, waiting for, or finished. |
| `title` | base64 | A label for one record among several. |
| `id` | `a/b/c` path | Sub-records; absent means the root record. |

`working` and `blocked` are dropped when the process exits or a new shell
prompt starts (OSC 133 A); `done` and `error` stay until the person has
seen them. A program asks `OSC 7501 ; ?` and then sends DA1 (`CSI c`): it
reports only if the 7501 answer arrives first.

Spec: <https://control-codes.page/proposals/osc-7501/>,
<https://www.superlogical.com/rex/docs/build/program-status>.

## What tmux keeps, and why

tmux master (commits 434ab3a "Minimal support for OSC 7501 program
status", tmux issue 5830, and 9e5702f "Forward active pane OSC 7501
status", issue 5907, both from Brian Cosgrove) answers the query and keeps
one root record per pane in three formats:

| tmux format | From |
|---|---|
| `#{pane_program_state}` | `state` |
| `#{pane_program_name}` | `app` |
| `#{pane_program_message}` | `msg`, decoded |
| `#{pane_program_kind}` | `kind`, since 2026-12-14 (see below) |

Dropped: `progress`, `title`, every record with an `id` (and `kind`, until
2026-12-14). The
record is cleared on OSC 133 A, not on process exit.

Why, in nicm's words on tmux issue 5713: he finds the protocol "far too
complicated and heavyweight for what should be a relatively simple thing",
objects to the spec's minimum of 64 records per terminal ("instead of the
bare minimum being one and the records and IDs being optional
additions"), and would not add the code and state for full support with
so few programs using it. He read Codex, which only ever sends
`state=…:app=codex` and `state=clear`, and settled on "just implement the
one root record per pane for now … I think we can ignore `kind` and maybe
`title`", and on clearing at OSC 133 A because tmux cannot know when the
process exits. He was open to folding it into OSC 9;4 (which has a
percentage) and invited a PR for the narrow version.

What he turned down is mostly the records and ids. `kind` is one more
value on the root record — a `#{pane_program_kind}` — which does not
conflict with the narrow design, and the case argued in that issue for
reopening it ("seeing which of several agents is waiting for me") is the
one `kind` answers.

**Kept since 2026-12-14.** nicm applied tmux/tmux#6000 to OpenBSD
(OpenBSD eb139b89, tmux b5fa845f "Keep the OSC 7501 kind of a blocked
program status"). On the PR he first suggested folding it into the state
(`blocked-permission`, `blocked-question`, `blocked-auth`), and kept it a
separate field after the reply that plain `blocked` stays either way —
`kind` is optional — so one equality test on the state still says
"waiting". He changed two things when applying it:

- `kind` is not checked against the protocol's three words. Any non-empty
  value up to 32 bytes is kept, cleaned (control characters made visible,
  `#(` defused): tmux does not use it, and a list would turn a new word
  in a later revision into an incompatibility. So a reader must expect
  any word, and treat one it does not know as plain `blocked`.
- The formats tmux draws (tree and switch mode) show the kind and the app
  through `q/e`, which doubles each `#` so a program cannot send a style
  (`#[fg=red]`) into tmux's own display.

## How it was measured

A program inside tmux cannot be watched past tmux, so each agent was run
outside tmux under a stand-in terminal, `Tools/Osc7501Probe/fake_term.py`:
a pty that answers the agent's terminal queries the way a terminal would
(`OSC 7501 ; ?` answered "supported", ahead of the DA1 answer), records
every OSC, APC and DCS sequence the agent writes, parses each OSC 7501
report with `msg` and `title` decoded, and keeps the screen as text
(pyte) so the session could be driven by keys. Each agent ran in an empty
scratch git folder, in its default approval mode (Claude
`--permission-mode default --model haiku`; Antigravity cycled with
Shift-Tab out of Auto into the mode that asks), and was taken through:
trust the folder → run `touch probe-made.txt` (needs approval) → approve
→ ask a multiple-choice question → answer → start a long reply and
interrupt it → exit.

What it did not cover: `error` (not provoked), `auth`, and an agent that
exits mid-turn.

## Claude Code 2.1.341

| s | Report | `msg` decoded |
|---|---|---|
| 0.09 | `blocked` `kind=permission` | trust this folder |
| 19.8 | `clear` | |
| 20.1 | `idle` | |
| 38.6 | `working` | |
| 40.6 | `working` | Creating empty file probe-made.txt in the working directory |
| 40.6 | `blocked` `kind=permission` | approve Bash: touch probe-made.txt |
| 59.0 | `working` | |
| 61.0 | `done` | |
| 79.3 | `working` | |
| 80.8 | `working` | Do you prefer red or blue? |
| 80.8 | `blocked` `kind=question` | answer: Do you prefer red or blue? (Red · Blue) |
| 102.5 | `working` | |
| 103.4 | `done` | |
| 114.9 | `working` | (long reply, interrupted with Ctrl-C) |
| 119.5 | `idle` | |
| 135.8 | `clear` | (on `/exit`) |

Keys ever sent: `state`, `app`, `kind`, `msg`. Never `progress`,
`title` or `id`.

- `working` carries the step's own description as `msg` (the same line
  Claude shows beside a tool call).
- `blocked` says the tool and the command (`approve Bash: …`), or the
  question and its options (`answer: … (Red · Blue)`).
- `done` has no `msg`. Typing the next prompt sends nothing; the next
  report is `working` when it is sent.
- Interrupted is `idle`, as the spec asks. Exit is `clear`.

Other sequences it wrote: OSC 8 hyperlinks, OSC 0 title (`Claude Code`),
OSC 11 query, DA1, XTVERSION, DECRQM 2026 and 1016, the kitty keyboard
query (`CSI ? u`), and one kitty graphics query,
`APC G i=31,s=1,v=1,a=q,t=d,f=24;AAAA`. No OSC 9;4 progress, no OSC 9 /
777 / 99 notifications, no OSC 133.

That graphics query explains text seen in the owner's prompt the same day:
`Gi=31;OK`, three times. It is a terminal's answer (`APC G i=31;OK`) to a
Claude Code's query, arriving somewhere that does not read it — under
tmux, presumably a pane that did not ask (inferred from the id, not
traced).

## Antigravity CLI 1.5.27

| s | Report | `msg` decoded |
|---|---|---|
| 0.13 | `blocked` `kind=permission` | Trust this folder? |
| 16.6 | `idle` | |
| 46.8 | `working` | |
| 51.8 | `blocked` `kind=permission` | Approve Bash: '~/.local/bin/attache-host' guard run --agent agy --rules-snapshot 3f1… |
| 73.6 | `working` | |
| 77.3 | `done` | Ran \`touch probe-made.txt\` via the shell tool. A pre-tool hook modified \`CommandLine\` before execution, and the command exited with code \`0\` with no output. |
| 98.9 | `idle` | (prompt sent) |
| 98.9 | `working` | |
| 103.9 | `blocked` `kind=question` | Do you prefer red or blue? |
| 123.5 | `working` | |
| 127.2 | `done` | Got it — you prefer Red. |
| 137.8 | `idle` | (prompt sent) |
| 137.8 | `working` | (long reply, interrupted with Esc) |
| 143.5 | `idle` | |
| 155.6 | `idle` | (on `/exit`; no `clear`) |

Keys ever sent: `state`, `app`, `kind`, `msg`. Never `progress`,
`title` or `id`.

- `working` has no `msg`.
- `blocked` on a command shows the command as Antigravity runs it, which
  under the privacy guard is the guard's wrapper, cut in the middle: the
  real command (`touch …`) is not in the message.
- A question's `msg` is the question, without the options.
- `done` carries the final reply's text as `msg` — Claude's does not.
- Sending a prompt reports `idle` and then `working`.
- Interrupted is `idle`. Exit leaves `idle`, never `clear`.

Other sequences it wrote: OSC 11 query, DA1, DA2, XTVERSION, DECSCUSR
reset (`CSI 0 SP q`), DECRQM 2026 and 2027, `CSI ? u`, a cursor position
query. No OSC 0/2 title, no progress, no notifications, no OSC 133.

## What this means for Attaché

```
what we read from tmux (attache-host 0.3.49, `program`):
    state   idle / working / blocked / done / error   — both agents
    app     claude-code / antigravity
    msg     Claude: the step while working, what it waits on while blocked
            Antigravity: what it waits on while blocked, the reply when done
    kind    permission / question — tells "approve" from "answer"
            (attache-host 0.3.53, on a tmux from 2026-12-14 or later)
what neither agent sends:
    progress, title, id
```

- `blocked` alone already says "needs you" without reading the screen,
  and on a new enough tmux `kind` tells approval from question too.
  Pressing a key still needs the screen: `input --if` checks the screen
  it answers is still there, and the report says nothing about which
  options a question offers.
- `msg` is worth showing: it is the most direct "what is it doing / what
  does it want" there is.
- `done` and `error` are meant to stay until seen — the same idea as the
  rail's unread finished turn.
- A tmux PR adding `#{pane_program_kind}` is the one change that would
  bring `kind` through; it is small and inside nicm's narrow design.
  Sent 2026-12-10 as tmux/tmux#6000: kind kept on the root record while
  `blocked`, shown in tree and switch mode, forwarded to the outer
  terminal; tested with a regress group and with Claude Code in a pane
  (`permission` at the approval, `question` at the question, both
  forwarded). Applied 2026-12-14, with the two changes above.

## Reproducing

```sh
python3 -m venv /tmp/probe-venv && /tmp/probe-venv/bin/pip install pyte
mkdir -p /tmp/probe-work && cd /tmp/probe-work && git init -q
/tmp/probe-venv/bin/python ~/Code/Attache/Tools/Osc7501Probe/fake_term.py /tmp/probe-out -- claude --permission-mode default
# keys, one JSON string per line, into the control FIFO:
printf '%s\n' '"\r"' > /tmp/probe-out/ctl
# the reports, the other sequences, the screen:
cat /tmp/probe-out/reports.jsonl /tmp/probe-out/sequences.jsonl /tmp/probe-out/screen.txt
```

Run it outside tmux. The agent's welcome screen shows its signed-in
account, so filter `screen.txt` before pasting it anywhere.
