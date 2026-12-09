# The TUI's tools: your own programs beside Git, PRs and Issues

Decided with the owner on 2026-12-08. The TUI's right-hand side used to hold
three fixed tools (Git, PRs, Issues). Any terminal program can now be added
as a tool — macmon, htop, btop, yazi — and each one says what it follows.

## What a tool follows

A tool's `scope` says when it needs a new copy and which machine runs it.

| scope | a new copy when | runs on | examples |
|---|---|---|---|
| `folder` | the current window's folder changes | the current window's host | lazygit, yazi |
| `host` | the current window is on another host | the current window's host | htop, btop |
| `local` | never | always this machine | macmon |

The owner ruled out a separate "follow the repository" scope: two windows in
subfolders of one repository restart lazygit once, and that is acceptable.
Git, PRs and Issues are built in and follow the folder.

## A tool's life

```
the current window or host changes (only on a fresh list from tmux, never on a timer):
    work out the key the shown tool needs now
        folder → host + folder,  host → host,  local → nothing
    if the key is the one already shown: nothing happens   ← htop, macmon never restart
    else if a paused copy with that key is kept: show it again (SIGCONT, then a redraw)
    else: start a new copy

a copy goes out of sight (another tab, the side closed, another folder or host):
    if it was started less than 3 s ago (still starting): it is ended
    else: it is paused with SIGSTOP on its process group, not ended
        (keep_running = true leaves it running instead)
    a folder tool keeps at most 3 copies; the one looked at longest ago is ended

the program quits by itself (q in lazygit):
    its last screen stays, with a line saying Enter runs it again
```

Paused rather than left running because a hidden htop or macmon redraws every
second for nobody, and lazygit fetches on its own timer: hidden work is
exactly what the project's rules forbid. Paused rather than ended because the
point of a `host` or `local` tool is that it does not restart.

Ended rather than paused while it is still starting, because a program asks
the terminal things as it starts and gives up waiting after about a second.
yazi paused in the middle (a window passed through on the way to another)
said "Terminal response timeout" when it was shown again, and the answers,
arriving late, were read as typed keys: the `;` in `11;rgb:…` opened its
shell prompt. Measured 2026-12-09 with yazi 26.1: a window passed through
10–50 ms after the copy started did it every time.

## The configuration: always full paths

`[[tool]]` blocks in `~/.config/attache/config.toml`. **The file holds full
paths only** (the owner's rule): a person types a name in Add Tool…, and what
is written is that program's full path, found where it will run. The path
keeps its symlink (`/opt/homebrew/bin/htop`, never the Cellar path that
`brew upgrade` removes). Program and arguments are kept apart, so a path with
a space in it needs no quoting.

```toml
[[tool]]
name = "htop"
program = "/opt/homebrew/bin/htop"   # on this machine
args = ["-d", "20"]
scope = "host"
[tool.program_on]
seoul = "/usr/bin/htop"              # on the host named seoul
```

A `folder` or `host` tool runs on whatever host the window is on, and the
path differs from host to host, so each host has its own line. Add Tool…
looks the program up on this machine and on every host that is connected,
through that host's login shell. A host with no line yet (added later, or
down at the time) shows a line in the tool's place saying so, and a click
looks it up and writes the line: the file is changed only when asked.

Git keeps its `git_tool_command`, which may still be a bare name.

## Where they are shown

- The rail's title row shows as many tools as fit; when some do not, the
  last button is `⋯`, which opens the Tools menu.
- The side's header row shows the tabs that fit, then `⋯` — always, since
  that menu is also where Add Tool… is — and the close button. After the
  active tab it says what that tool follows: the folder's name, the host's
  name, or "this machine".
- Ctrl-] T opens the Tools menu; g, P and i still open Git, PRs and Issues.
- The Tools menu groups the tools by what they follow and ends with Add Tool….
