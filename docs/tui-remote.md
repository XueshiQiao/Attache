# The TUI on remote hosts

How `attache-tui` reaches tmux on other machines. Decided with the owner on
2026-12-05; the parts marked *to measure* are not settled until they have been
run.

## The shape

One `attache-tui`, on the machine in front of the person, reaches every host
over ssh — the Mac app's model. A remote host needs tmux and attache-host and
nothing else; it never runs a TUI of its own.

Running a TUI on the far side was considered and set aside. Nested inside this
one's content half it would draw a second rail and lose every picture (the
embedded emulator has no image protocol); handed the whole terminal as a
launcher it shows one host at a time and has to be installed and kept current
on every host, Linux included. `ssh host` and then `attache-tui` there keeps
working as it always has, for a device that has only a terminal.

## Settings: `~/.config/attache/config.toml`

The one configuration file on the machine (the owner, 2026-12-09, issue
#51), shared with attache-host's tables; the TUI's keys and its `[[host]]` and
`[[tool]]` blocks are in it. Until then the TUI had a file of its own,
`~/.config/attache-tui.toml`, which it moves in once when it starts. The
removed Mac app's `~/.config/attache.toml` is not read.

```toml
sidebar_shows_git = true
sidebar_shows_agent_text = true
git_tool_command = "lazygit"
local_label = ""         # optional; the rail's heading for this machine

[[host]]
name = "mini"            # the host's identity; the rail's heading unless label says otherwise
ssh = "mini"             # an ~/.ssh/config alias, or user@host
label = ""               # optional; the rail's heading, and nothing else
tmux_path = ""           # optional; found on the first connection otherwise
tmux_socket = ""         # optional; a -L name on that host
git_tool_command = ""    # optional; runs on that host
ssh_config = ""          # optional; ssh -F, for a scratch config in tests
```

`[[host]]` has the Mac app's field names, so a block can be copied between the
two files. What a host *holds* — tags, projects, icons, the privacy guard —
stays on the host and is read through attache-host, so every client still sees
the same lists; those are not settings of any client.

The TUI writes this file in two places: Add Host appends a `[[host]]` block
at its end, and Rename on a host's heading sets or removes one key —
`local_label`, or `label` in that host's block — through `toml_edit`, which
keeps every other byte, comments included (`settings::with_label`'s test
asserts the exact bytes). Removing a host, and everything else in the file,
is done by hand.

## ssh

```
first connection to a host:
    /usr/bin/ssh -o ControlMaster=auto -o ControlPersist=10m
                 -o ControlPath=~/.cache/attache-tui/ssh/%C … host
    run on a pty in the content half, so ssh's own questions (an unknown host
    key, a password, a key's passphrase) are answered by the person in place;
    once it has authenticated, ssh backgrounds the master by itself
every later process — tmux commands, the control client, attache-host, the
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
| `attache-host agents --watch` | one | one, over ssh |
| a chat page's `follow` / `input` | the page in front | the same, over ssh |
| `usage --watch` | one | none: usage belongs to the account, not the host |
| the content half | `tmux attach -t $N` | `ssh -t host … tmux attach -t $N` |

**Finding its own client** (measured, see below). The TUI tells its client from the
others by `#{client_pid}` equalling its `tmux attach` child's pid. Over ssh the
local pid is ssh's. The plan: the remote command prints the shell's `$$` in a
private escape sequence and then `exec`s `tmux attach`, which keeps that pid;
the TUI's pty reader takes the sequence out before the emulator sees it.

## What reads this machine's disk today

| | today | on a remote host |
|---|---|---|
| repository and branch on the rail | `.git/HEAD`, no git | a new attache-host verb that reads the same files on the host |
| PRs / Issues | finds `.git` locally first | `github --path` already finds it on the host |
| project icons | the image file | `icons --data` |
| Mermaid | the PNG path | `mermaid --inline` |
| a picture a chat row links | the file | a new attache-host verb that reads a file, capped |
| Git tool | lazygit here | `ssh -t host 'cd <dir> && exec <git_tool_command>'` |
| a link to a file in a chat row | opened here | its path copied |
| Open in Finder | yes | not offered |

## Installing attache-host on a host

The builds come from `host/dist/`, found beside the TUI rather than compiled
into it: the four of them are about 61 MB, of which roughly 85% is the Mermaid
renderer (measured 2026-12-05: 11.9 MB for darwin-arm64, 1.8 MB with merman
taken out), and folding that into `attache-tui` would slow every
`tui/reload.sh`. The TUI looks in `<its folder>/attache-host-dist/`, then
`<its folder>/../../../host/dist/` (a build run from the repository). It reads
`attache-host version` and `uname -sm` on the host and installs only over an
older version or none, as the other clients do. Nothing is downloaded.

## Not in the first version

The embedded Tailscale node the Mac app has. The TUI uses the system's ssh and
whatever Tailscale the machine has.

## Order of work

1. ~~The settings file, with the keys read from `attache.toml` moved to it.~~
   Done 2026-12-05.
2. ~~The ssh layer and one remote host end to end, as `attache-tui --host
   <name>`.~~ Done 2026-12-05 — see "Where it stands". (Moved ahead of the
   next step: it proves the transport before the larger change to the ids.)
3. ~~A host in every id the TUI keeps, and every host in one rail.~~ Done
   2026-12-05.
4. ~~Add Host… and the first connection in the content half; installing
   attache-host.~~ Done 2026-12-05. attache-host: this machine at start, the
   `--host` host before the TUI takes the terminal, every other host on its
   connection thread (`tui/src/install.rs`, the Mac app's rules). Sign-in:
   clicking the heading of a host that is down runs ssh on a pty in the
   content half's place — the front host's terminal is set aside, not closed
   — so ssh asks about an unknown key or a password where the person can
   answer; with `-f` it leaves the master behind and exits, the terminal comes
   back, and the host is read. If it ends without a master, the heading says
   ssh's last line, and hovering a heading shows the whole of it. Add Host…
   (the rail's menu) appends the block and signs in at once.
5. The rows of the disk table above that are still open.

## Where it stands

`attache-tui --host <name>` shows one `[[host]]` instead of this machine:
the master is made in the terminal before the TUI takes it over (so ssh asks
its questions the ordinary way), then the rail, the content half, the chat
pages, tags, projects, icons (`icons --data`), the Git tool and the PRs and
Issues tabs all run over it. A restart keeps the master; a quit ends it.
Usage is still read on this machine. The rail shows no repository or branch
for a remote window yet (row 1 of the disk table), a picture a chat row
links to says it is on the remote host, and a link to a file is copied.

**Every host is in one rail.** This machine (its server is the settings'
top-level `tmux_socket`, the Mac app's key, or the default one) and every
`[[host]]`, each under a heading once there is more than one. The host in
front is the one the content half attaches to; every other keeps its own
control client and `agents --watch`, so its rail rows follow tmux the same
way. Clicking another host's window, or `Ctrl-] n`/`p`/`s`/`S` walking past
a host's last window, brings that host to the front. The hosts not in front
connect on threads of their own with ssh in batch mode, so one that wants a
password or an answer about its key says so under its heading in ssh's own
words instead of waiting; clicking the heading tries again. A restart comes
back to the host that was in front, with each host's hidden windows,
folded sessions and terminal windows. `-L`/`-S` on the command line still
shows that one server alone: a test server never brings the real hosts in.

How it is built (`tui/src/hosts.rs`): the code that reads tmux and
attache-host works on `self.h`, one `HostState`. The host in front sits there
and the others wait in `others`; `with_host` swaps one in for as long as one
of its events is handled, its rows are drawn or a menu opened for it runs.
`select` on a host not in front records the choice and the main loop brings
that host to the front once the event is done. Every per-host id lives in
its `HostState`, chat pages included, because `@3` on two hosts is two
windows.

`Tools/TuiRemoteCheck/run.sh` runs it against a loopback sshd: the rail, a
non-ASCII session name, both clients, the TUI's own client following
`Ctrl-] n`, a restart keeping the master, this machine and an unreachable
host beside the remote one, `Ctrl-] n`/`p` crossing hosts, a window made on
a host not in front reaching the rail, and a quit leaving no client and no
ssh process — 16 cases. Mutation, 2026-12-05: without `tmux -u`, 4 of the
first 10 fail; refreshing only the host in front fails 4.

Still open: a remote window shows no repository or branch (step 5); the
heading has no menu yet, and a host is removed by editing the file.

Measured on the way, each now commented where it applies:

- **A remote tmux without a locale writes `_` for every byte it thinks
  unprintable**, the `\x01` field separators included, so the rail came up
  empty. ssh's `-F` skips `/etc/ssh/ssh_config` and its `SendEnv LANG`, and a
  host's sshd need not accept it anyway. Every tmux command now carries `-u`,
  as attache-host's already did (`$0_alpha` without, `$0\x01alpha` with).
- **ssh's own `%C` overflows a socket path** under a deep home folder ("too
  long", 104 bytes with ssh's 17-byte suffix). The master's name is a
  12-digit hash, in `/tmp/attache-tui-<uid>/` when even that does not fit,
  and that folder is used only when it is this user's and closed to others.
- **A command ssh runs directly does not see the login profile's PATH**:
  `command -v lazygit` found nothing that way and Homebrew's through
  `$SHELL -lc`. The Git tool runs through the login shell.
- **Finding its own client works as planned**: the far side prints `$$` (an
  OSC on the pty, a line before the control protocol) and `exec`s tmux,
  which keeps the pid.

Tests use a loopback sshd with its own keys and a scratch ssh config, and a
`-L` tmux server started with `-f /dev/null`, as `Tools/FilesCheck/run.sh`
does; the TUI under test is quit, and its pid checked gone, before that server
is killed.
