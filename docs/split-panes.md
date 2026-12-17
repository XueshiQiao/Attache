# Splitting a window into panes

What the owner decided on 2026-12-12, and why. Every client follows it.

## A split is a real tmux split

Splitting, from a chat page or from a terminal, is `split-window` in tmux:
a new pane in the same window. tmux owns the layout, so `tmux attach` from
an ordinary terminal, the TUI and the phone all see the same panes, and a
restart brings them back the way it brings back any split window (the
cards are per pane).

Rejected: making each "split" a separate tmux window that the TUI shows
side by side. A tmux client shows its session's current window, so two
windows at once need extra sessions (grouped sessions) that appear in
`tmux ls`, in the phone's list, and stay behind if the TUI dies; which
windows belong together would be state tmux does not hold; and a person's
own tmux panes would still exist, so there would be two kinds of split.

## What the new pane runs

```
if the split is made from a chat page:
    the same agent with the same command line, in the same folder,
    without the flags that continue a conversation (--resume <id>,
    --continue, --conversation=…): a new conversation, not a copy
    e.g. the pane runs `claude --model opus` → the new one runs
    `claude --model opus`
otherwise (from a terminal):
    the default shell, in the folder of the pane it was split from
    (`split-window -c '#{pane_current_path}'`)
```

Working out "the same agent and command line" is attache-host's job
(`attache-host split`), since only attache-host knows what an agent is; the
TUI and the phone both call it, so both do the same thing.

## There is no "main pane"

Nothing records a main or first pane. Each question has an answer tmux
already holds:

```
which pane does the new one copy?
    the pane the split was made from — the page being read and typed in,
    or the pane the terminal's cursor is in
what is the window called, and which icon?
    one agent: that agent's title, as before
    two or more: the repository's name, else the folder's (host/README.md,
    "A window's name")
which conversation is in front, and who gets the keyboard?
    tmux's active pane; a click on a pane is `select-pane`. When the
    active pane closes, tmux picks the next one and the clients follow
what happens when a pane closes?
    the others fill its place and tmux renumbers them (measured: after
    pane 0 closes, pane 1 is pane 0); the last pane closing closes the
    window. Closing a pane is its own menu item and asks first.
```

If "the first pane" is ever needed, it is the lowest `pane_index`, which
tmux keeps right as panes close.

## How the TUI shows a split window

The content half shows tmux's drawing of the whole window, with a chat
page drawn over each agent pane, exactly where tmux has it
(`App::tiles`, `tui/src/chat/mod.rs`). A page covers its pane completely
or not at all; borders and the status line are always tmux's. Each pane
turns between page and terminal on its own (`Ctrl-] t`). Dragging a
border is tmux's: the mouse goes to tmux, the layout changes, the pages
follow. The owner tried it on 2026-12-12 with two Claudes and a shell and
was satisfied, dragging included.

## Zoom is how one pane is seen alone

tmux has no command that hides a pane (checked on next-3.9's command
list). Its zoom (`resize-pane -Z`) is the way: the owner chose it on
2026-12-12 over moving a pane out to a window of its own and back
(`break-pane` / `join-pane`), which would put a window in the rail and
need a record of where it came from.

```
zoom:     Ctrl-] z, the window's menu (Zoom Pane), a page's Zoom button
zoomed:   the one pane fills the window; a chat page there has the tabs
          of the window's agents, and a tab or a rail child line zooms the
          pane it names — `select-pane -Z` (measured on next-3.9: a plain
          select-pane unzooms, -Z keeps the window zoomed on the new pane)
restore:  Ctrl-] z again, Restore Panes on the menu, the page's Restore
```

Zoom is tmux's, so `tmux attach` from anywhere shows the same zoom.

## The phone shows one conversation at a time

On phones and tablets alike (the owner, 2026-12-12): never two chat pages
side by side. The phone's chat page switches between the agents of one
window.

Its agent list (the host's page and the chat page's drawer, one
component) keeps its state groups, and a window with agents in two or
more panes is one entry in it (the owner, 2026-12-15, picked from
`docs/android-drawer-window-card-designs.html`):

```
which group does the window go in?
    its most urgent agent's: Needs you, else Working, else Done, else Idle
    e.g. one agent waiting for you, one working → Needs you
folded:   the most urgent agent's row, the edge of the next card under it,
          the folder's name and "+N" above
unfolded: every agent's row, in pane order, on a panel under the name
          (a tap on the name or the edge; the window of the page being
          read is always unfolded)
```

Each row has an avatar for the agent's kind, ringed in its state's
colour. Nothing on it moves: the owner ruled out a spinning ring, which
costs power and says nothing a still one does not.

## Steps

Done so far: the TUI's pages over the panes (d905ad3); 1 and 2 below,
with zoom (2026-12-12); 3 on the phone (AttacheAndroid a6efe446, b145;
the list's stacks in 8bb55fb0, b148).

1. attache-host `split <%pane> [--down] [--shell]` — exact argv of the
   agent process, conversation flags dropped.
2. TUI: Split ▸ (right or down; a new agent like the pane's, or a shell),
   Zoom Pane / Restore Panes and Close Pane… in the window menu, and
   `Ctrl-] %`, `"`, `z`, `X`; from a terminal, a shell.
3. Android: the terminal's split menu keeps the folder and gains Close
   Pane; the chat page gains a split button and switches between a
   window's agents; the list groups a window's agents.
