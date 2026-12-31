# Forking a conversation

What the owner decided on 2026-12-31, and why. Every client follows it.

## What it is

A fork is a copy of a conversation, opened where it can be seen, while the
original stays where it is and is not touched. It is three steps:

```
write a copy of the conversation, under an id of its own
open a window, or a pane to the right or below
run the agent there on the copy: `claude --resume <the copy's id>`
```

It is called Fork everywhere. "Branch" is not used: beside a list that shows
git branches it reads as one of them.

## Two ways in, the same three places

```
the window's menu:      Fork ▸            New Window | Right | Down
a message's own menu:   Fork From Here ▸  New Window | Right | Down
```

**A copy holds whole turns and nothing else** (the owner, 2026-12-31). A turn
is something the person said and everything the agent did until it had
answered it.

```
if it was asked for on something the person said:
    every turn before it; those words are NOT in the copy's conversation,
    they are in its draft, to be changed and sent or deleted
    if there is no turn before it: a new conversation, the words in its draft
else if it was asked for on anything the agent said or did:
    every turn up to and including the one that is in, to its end;
    the draft is empty
    if that turn is still going: not offered, and the menu says why
else (the window's menu):
    every finished turn; one still going is left out and goes on in the
    original
```

For example, in `ask1 answer1 | ask2 answer2 | ask3 (tools) answer3`: on ask3
the copy is turns 1 and 2 with ask3 in the draft; on answer3, or on a tool
step of turn 3, it is all three.

On the phone a long press on a message selects its text, so Fork is a word to
tap: under each message of the person's (before its number, since a floating
button lies over the end of that line), on each finished turn's card beside
Copy, and in the top bar's split menu for the whole conversation. The places
are the same three. `scripts/emulator_fork_check.py` in AttacheAndroid does it
on the emulator.

Rejected: catching `/fork` typed in the page's draft. It would be a third way
in that says neither where the copy opens nor from which message. Typed
there, `/fork` and `/branch` still reach Claude and mean what Claude says.

## What a fork does not do

Files are not copied and do not go back: the copy works in the same folder,
as it is now. Two agents in one folder can overwrite each other's work.

## How the copy is made

attache-host writes the file (`host/src/fork.rs`), in the shape `/branch`
writes, and starts `claude --resume <copy>` in the window or pane. It is a
plain resume, so a copy comes back after a restart of tmux like any other
conversation. Its cost is that the format is Claude Code's own and may change:
`Tools/ForkCheck` is run on each new version.

What the person went back on (Claude's rewind) is left out: Claude takes up a
transcript at its last message, so a turn left in could be where the copy goes
on from.

## Measured on Claude Code 2.1.358, 2026-12-31

**A copy reads the original's prompt cache.** With a login, on Haiku: the
original's one request had 64,697 tokens cached; the first request of a copy
written by us read 64,696 of them, and so did one made by `--fork-session`,
with the folder's git status changed in between. Both then wrote 28k of their
own, which is what Claude adds when a conversation is opened again.

A resumed conversation goes on with the model in its transcript, unless
`--model` is given, and not with its effort. So a copy is started with the
effort the original is on, and without a `--model` it no longer uses.

With made-up transcripts, a HOME of its own and no login:

- `--resume <id> --fork-session` writes no transcript until something is said
  in the copy, so a chat page has nothing to show; and the copy's title is the
  original's.
- `--resume-session-at <message>` is ignored outside print mode.
- `/branch` moves the pane it is typed in to the copy. It writes the copy's
  file at once, each message with `forkedFrom: {sessionId, messageUuid}`.
- A transcript written by us in that shape, cut after an earlier answer, is
  opened by a plain `--resume` and ends where it was cut.
- A conversation copied in the middle of a tool call shows that call as
  "Interrupted".
