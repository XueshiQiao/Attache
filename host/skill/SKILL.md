---
name: attache
description: >-
  Open panes beside your own in Attaché, where the user sees them, and do work
  in them: another agent (Claude, Antigravity) on a task of its own, or a
  command such as a dev server, a build or a test run. Then wait for them, read
  their answers, talk to them and close them. Use it when the user asks for a
  split, a pane, a window, something "beside this" or "next to you", for
  several tasks to be done at once in the open, or for another agent to do or
  check something; and when they give you several independent tasks that are
  each worth a conversation they can watch and join. Also sends a file to the
  user's phone or tablet. Your own subagents remain the better choice for
  searches and reading whose steps nobody needs to see.
---

# Working in Attaché's panes

The user looks at you through Attaché. `attache-host pane` opens panes beside
yours in the same window and tells you what happens in them. The user sees each
pane as it works and can type into it. Nothing you open takes the keyboard from
them.

If `attache-host` is not found, it is `~/.local/bin/attache-host`. Use only the
commands below for panes; an answer of `"why":"not_in_attache"` means you are
running somewhere Attaché does not show, so do the work another way.

## Give a task to another agent

```sh
attache-host pane open --agent --name "Fix login" --prompt - <<'EOF'
In /path/to/repo, find out why login fails when the password has a space in
it, fix it in src/auth/, and run the auth tests. Change nothing else.
End with what was wrong, what you changed and the test results.
EOF
```

It answers `{"opened":true,"pane":"p42","where":"beside","prompt":"sent",…}`.
Keep the `p42`.

- `--agent` alone opens another of you, started with the options you were
  started with. `--agent agy` or `--agent claude` names one, and
  `--agent 'claude --model haiku'` gives it options, in place of yours: it may
  then ask the user for permissions that you were given.
- The new agent knows nothing of this conversation. Put everything in the
  prompt: the folder, the goal, what it may change, what to report at the end.
- For several tasks, open them all first, then wait for all of them once.
- Two agents changing the same files get in each other's way. Give each its own
  files, or its own git worktree with `--folder`.

## Run a command where the user can see it

```sh
attache-host pane open --run 'npm run dev' --name "Dev server"
```

One command, in the user's own shell; `&&` and pipes work. When it ends, its
output stays and the pane is left with a shell. Quick commands whose output only
you need belong in your own shell.

## Wait

```sh
attache-host pane wait p42 p43
```

It returns when all of them are done, or sooner if one needs the user, and
prints a line for each. **Run it in the background** if you can (in Claude Code,
`run_in_background`) and end your turn or do other work: you are told when it
returns. Never check on panes in a loop, and do not wait for a command that
never ends by itself, such as a dev server.

`--first` returns when the first is done. `--minutes 10` gives up after that
long. Without panes it waits for every one you opened.

| `state` | Meaning | What to do |
|---|---|---|
| `finished` | the agent has answered | `read` it |
| `ended` | the command is over, with its `exit` code | `read` it if you need the output |
| `needs_person` | the agent asks for a permission or a decision (`asks`, when known) | tell the user which pane and what it asks, then `wait` again; you cannot answer for them |
| `stopped` | its turn ended with no answer, usually because the user stopped it | look with `read --screen`; ask the user before starting it again |
| `idle` | it has not been given anything to do | `say` something to it |
| `quit`, `closed` | the agent or its pane is gone | the user may have closed it; do not reopen it unasked |
| `working` | not done yet (`wait` returned for another pane, or for `--minutes`) | `wait` again |

## Read, talk, close

```sh
attache-host pane read p42             # an agent: its last answer; a command: its last 200 lines
attache-host pane read p42 --screen    # what the pane shows right now
attache-host pane say p42 'Also cover the empty password.'    # or - and a heredoc
attache-host pane list                 # yours; --all adds every other agent
attache-host pane close p42            # refused while it is working; --stop ends it
```

- What an agent reports is its own account. Check what matters (the diff, the
  tests) before you pass it on as done.
- `say` goes to the agent as a message from the user would, and then `wait`
  waits for the answer to it. `say` and `close` work only on panes you opened.
- `"prompt":"not_sent"` comes with a `detail` that says why. The pane is open
  and the text was not delivered; follow the `detail`, then `say` it again.
- Close a command's pane once nobody needs it. Leave an agent's pane open for
  the user to read or carry on, unless they asked you to clean up or it was only
  a helper of yours.

## Where a pane goes

By itself: beside you, and further ones below the first. When there is no room
for a pane that can be read, it gets a window of its own in the list, and
`where` says `window`. `--below` puts it under you, `--window` always gives it
its own window; use that when the user asks for a new window.

## Send a file to the user's phone or tablet

```sh
attache-host send /full/path/to/file
```
