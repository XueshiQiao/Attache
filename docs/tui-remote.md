# The TUI on remote hosts

How `attache-tui` reaches tmux on other machines. Decided with the owner on
2026-12-05; the parts marked *to measure* are not settled until they have been
run.

## The shape

One `attache-tui`, on the machine in front of the person, reaches every host
over ssh — the Mac app's model. A remote host needs tmux and attache-cli and
nothing else; it never runs a TUI of its own.

Running a TUI on the far side was considered and set aside. Nested inside this
one's content half it would draw a second rail and lose every picture (the
embedded emulator has no image protocol); handed the whole terminal as a
launcher it shows one host at a time and has to be installed and kept current
on every host, Linux included. `ssh host` and then `attache-tui` there keeps
working as it always has, for a device that has only a terminal.

## Settings: `~/.config/attache-tui.toml`

The TUI's own file (the owner, 2026-12-05: the TUI is meant to be the client
they use most, so it does not lean on the Mac app's settings). Nothing is read
from `~/.config/attache.toml` any more, and nothing is imported from it.

```toml
sidebar_shows_git = true
sidebar_shows_agent_text = true
git_tool_command = "lazygit"

[[host]]
name = "mini"            # what the rail calls it
ssh = "mini"             # an ~/.ssh/config alias, or user@host
tmux_path = ""           # optional; found on the first connection otherwise
tmux_socket = ""         # optional; a -L name on that host
git_tool_command = ""    # optional; runs on that host
ssh_config = ""          # optional; ssh -F, for a scratch config in tests
```

`[[host]]` has the Mac app's field names, so a block can be copied between the
two files. What a host *holds* — tags, projects, icons, the privacy guard —
stays on the host and is read through attache-cli, so every client still sees
the same lists; those are not settings of any client.

The TUI writes this file only to add or remove a host, through `toml_edit`,
which keeps the person's comments and layout. Everything else in it is written
by hand.

## ssh

```
first connection to a host:
    /usr/bin/ssh -o ControlMaster=auto -o ControlPersist=10m
                 -o ControlPath=~/.cache/attache-tui/ssh/%C … host
    run on a pty in the content half, so ssh's own questions (an unknown host
    key, a password, a key's passphrase) are answered by the person in place;
    once it has authenticated, ssh backgrounds the master by itself
every later process — tmux commands, the control client, attache-cli, the
content half's tmux attach:
    /usr/bin/ssh -o ControlMaster=no -o ControlPath=<same> -o BatchMode=yes
                 -- host '<the command, quoted word by word>'
at start:
    `ssh -O check` first; a master that outlived a restart is used as it is
at quit (not at a restart):
    `ssh -O exit`
```

- A connection that dies is noticed by ssh's own `ServerAliveInterval`
  packets, which start no process. It is made again only when the person
  clicks the host, selects one of its windows, or the terminal regains the
  focus — never on a timer (AGENTS.md).
- Every remote command crosses two shells and a session id is `$N`, so each
  word is single-quoted and the result is checked by running it through a real
  `/bin/sh` with an ssh stand-in, as `Tools/TransportCheck` does for the Mac
  app.
- The content half's `TERM` stays `xterm-256color` on the far side.
- A host's tmux binary and server must report the same version, as locally.

## What runs per host

| | this machine | a remote host |
|---|---|---|
| control client (`-f no-output,ignore-size`, reports colours) | one | one, over ssh |
| `attache-cli agents --watch` | one | one, over ssh |
| a chat page's `follow` / `input` | the page in front | the same, over ssh |
| `usage --watch` | one | none: usage belongs to the account, not the host |
| the content half | `tmux attach -t $N` | `ssh -t host … tmux attach -t $N` |

**Finding its own client** (*to measure*). The TUI tells its client from the
others by `#{client_pid}` equalling its `tmux attach` child's pid. Over ssh the
local pid is ssh's. The plan: the remote command prints the shell's `$$` in a
private escape sequence and then `exec`s `tmux attach`, which keeps that pid;
the TUI's pty reader takes the sequence out before the emulator sees it.

## What reads this machine's disk today

| | today | on a remote host |
|---|---|---|
| repository and branch on the rail | `.git/HEAD`, no git | a new attache-cli verb that reads the same files on the host |
| PRs / Issues | finds `.git` locally first | `github --path` already finds it on the host |
| project icons | the image file | `icons --data` |
| Mermaid | the PNG path | `mermaid --inline` |
| a picture a chat row links | the file | a new attache-cli verb that reads a file, capped |
| Git tool | lazygit here | `ssh -t host 'cd <dir> && exec <git_tool_command>'` |
| a link to a file in a chat row | opened here | its path copied |
| Open in Finder | yes | not offered |

## Installing attache-cli on a host

The builds come from `cli/dist/`, found beside the TUI rather than compiled
into it: the four of them are about 61 MB, of which roughly 85% is the Mermaid
renderer (measured 2026-12-05: 11.9 MB for darwin-arm64, 1.8 MB with merman
taken out), and folding that into `attache-tui` would slow every
`tui/reload.sh`. The TUI looks in `<its folder>/attache-cli-dist/`, then
`<its folder>/../../../cli/dist/` (a build run from the repository). It reads
`attache-cli version` and `uname -sm` on the host and installs only over an
older version or none, as the other clients do. Nothing is downloaded.

## Not in the first version

The embedded Tailscale node the Mac app has. The TUI uses the system's ssh and
whatever Tailscale the machine has.

## Order of work

1. The settings file, with the keys read from `attache.toml` moved to it.
2. A host in every id the TUI keeps, still with this machine alone.
3. The ssh layer — master, quoting — with its check.
4. One remote host end to end: control client, the content half and its own
   client, chat, tags, projects.
5. Add Host…: the first connection, finding tmux, installing attache-cli.
6. The rows of the disk table above.

Tests use a loopback sshd with its own keys and a scratch ssh config, and a
`-L` tmux server started with `-f /dev/null`, as `Tools/FilesCheck/run.sh`
does; the TUI under test is quit, and its pid checked gone, before that server
is killed.
