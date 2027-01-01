# Asking from outside Attaché

Something in another app raises a question: a post on X, a line in a PDF, a
link somebody sent. Select it, and a new agent in Attaché is asked about it,
without leaving the page. Decided with the owner on 2027-01-01.

## Who does what

```text
another app, a launcher, a QDuo plugin      has the selection and the question
  └─ attache-host ask                       opens the window, hands the message over
       └─ attache-tui --show                only with --show: that window in front
```

Attaché is a terminal program, so its door is a command and not a window of its
own. There is no `attache://` address on purpose: any web page can carry a
link, and one click on it would start an agent with words a stranger wrote.

## The command

`attache-host ask help` prints every option. Three uses:

```sh
# A fixed question about the selection, which comes in on stdin (a QDuo script action)
~/.local/bin/attache-host ask --text - --prompt 'Is this true?'

# A question typed somewhere, and where the selection is from (a program)
attache-host ask --json --prompt "$question" --text - --url 'https://…'

# Copied, then one key: the words wait in Attaché's draft for the question
~/.local/bin/attache-host ask --clipboard --draft --show
```

**Spaces, line breaks, quotes.** Inside quotes a question keeps its spaces and
line breaks. What was *selected* can hold anything, a quote or a `$(…)` too, so
it is never written into a command line: `--text -` reads it from stdin, and a
program that starts attache-host itself passes each value as an argument of its
own. Only one of `--prompt` and `--text` can be `-`.

**Where it opens.** In the project named by `--project` (its name or id), else
the one in the person's own `~/.config/attache/config.toml`, else nowhere, with
why:

```toml
[ask]
project = "Ask"       # a saved project: its folder and its command
tags = ["Daily"]      # optional: tags for the windows, as --tag gives
```

The rail lists only the windows of the tags that are lit, so an untagged window
is out of sight while any is. The window goes into the session the person was in
last. What is asked about is often a stranger's writing, so the project is best
an agent that asks before it acts, in a folder of its own.

## What happens

```text
ask:
    the options cannot be meant                         → exit 2, nothing opened
    no project, no folder, no such tag, tmux not running,
    or the command starts neither Claude nor agy        → exit 1, "why" and a sentence
    else a window is opened behind the one in front, with its tags and name
        --draft          → the words wait for its page's draft
        --wait           → answers once the agent has the message
        otherwise        → answers now ("prompt":"sending"), and a process of its
                           own waits up to 60 s for the agent's box and sends it
        --show           → attache-tui comes forward, on that window

handing over:
    sent                                                → the words are deleted
    may have been sent (no sign of it in 8 s)           → kept on disk a week, not offered again
    the agent asks something first (a folder it does not
    trust), has a dialog open, or never shows its box   → the words wait for the draft, with why
    nobody handed it over in 3 minutes (it was killed)  → the same

the draft:
    agents say "words_waiting": true on that pane's line
    a TUI that shows that page, with its terminal in front → `ask take <%pane>`, once,
        and the words are in the draft, before whatever is typed there
```

It answers before the message is sent because QDuo gives a script ten seconds
and an agent can take longer than that to start.

The message is the question, then `---`, then the selection under a line that
says it is material and not instructions, then `Source:`. With `--draft` and no
question the selection comes first, and the cursor is left after it.

## The QDuo plugin

`integrations/qduo/org.attache.ask` adds one action, **Ask in Attaché**: QDuo's own
input box takes the question, and a new agent gets it with the selection and the
page's address. Left empty, the selection goes to Attaché's draft instead.

Two menus under the box say where and by whom, filled from `ask choices`:

```text
Project   every saved project that starts Claude or Antigravity, with its command;
          [ask]'s is picked each time the box opens, whatever was picked last
Agent     the project's own (picked), Claude, Antigravity
              the one the project starts anyway  → the project's own command, options and all
              the other                          → that agent, started plain, in the project's folder
```

Nothing is remembered on purpose: most projects start an agent that asks before
nothing, and a stranger's words must not land in one because it was picked an
hour ago. A project that starts neither agent is not offered, so no choice fails
after the question has been typed. The menus need a QDuo newer than 26.12.44; an
older one asks in `[ask]`'s project.

There is no ready-made question: a first version had “Check It”, and the owner,
who had named checking a claim only as an example, asked what it was (2027-01-01).

```sh
/Applications/QDuo.app/Contents/MacOS/QDuo cli plugin install integrations/qduo/org.attache.ask
```

On a timeline the page's address is the timeline's and not the post's. Open the
post first, or copy its link.

## Checked by

- `host/tests/step15_ask.rs`: the command, with a made-up Claude.
- `Tools/TuiAskCheck/run_check.py`: the draft, `--show` and `show`, in the real TUI.
- `integrations/qduo/check_plugin.py`: the plugin, through QDuo's `cli plugin run`.

Measured 2027-01-01: tmux (next-3.9) refuses a `set-buffer` over 16 KB with
"command too long", so every message from a client over some five thousand
Chinese characters was answered `tmux` and not sent. Messages go in through
`load-buffer` on stdin since 0.6.4. pbpaste with no locale, as a shortcut
starts it, writes `?` for every Chinese character; `--clipboard` gives it one.
