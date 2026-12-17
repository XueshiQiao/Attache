# The agents dashboard

`Ctrl-] a` in the TUI. What the owner decided, and what is still to come.

## Decided (2026-12-08)

- **A page of the TUI, not a program of its own.** Everything it needs — each
  host's `agents --watch`, the host/session/window lists, selecting a window,
  `attache-host input` — the TUI already has; a separate program would start a
  second watch per host and have to drive the TUI to switch windows.
- **It covers the rail and the content half.** The dashboard lists every
  window itself, so a rail beside it would say everything twice, and the
  workshop needs the width.
- **The workshop metaphor**, chosen over a map of islands and over pets: host,
  then tag, then one card per window with an agent in it (a board since
  the third pass, below).
- **Grouped by tag, not by tmux session** (later the same day). The first
  mockup grouped cards by host only and the owner asked for the session
  level; then the owner decided to move to one tmux session per host with
  tags telling windows apart, so the session's name is not shown anywhere.
  A window with several tags sits under the first in the host's tag order,
  once, with a dot in each of its tags' colours; one with none is under
  Untagged, last. The dashboard shows every agent whatever chips the rail's
  tag filter has lit.
- **The shelf can be turned off** (`d`): the owner was not sure it is needed,
  so both are there to try. Off, finished cards are found in place and `n`
  goes to the newest.
- **Usage is on the page**: the rail's numbers, drawn as rounded bars, at
  the top of the right-hand column above the shelf (beside the waiting band
  when the shelf is off).
- **Not looked at while covered**: a finished agent in the window under the
  dashboard is not reported `seen` until the dashboard is put away.

- **An agent is its icon, never its name, and no square behind it** (second
  pass, same day). Claude is Claude Code's own pixel crab, drawn in
  `dashboard.rs` from the welcome screen's quadrant blocks with the pixels
  the same half-cell shape, and it is the worker: it walks while it works,
  waves both claws when it needs the person, shuts its eyes when idle.
  Antigravity, Gemini and Grok are their marks with the chip taken off
  (`tui/assets/agents/marks/`), Codex its own cloud.
- **The look** (second pass, "ten times better"): on a terminal with kitty's
  picture protocol every card, tag panel, pill and usage bar is a
  rounded picture under the text, in colours worked out from the terminal's
  own text and background, so it reads on a light scheme and a dark one; a
  card has a band down its left edge in its state's colour and the selected
  card a ring in the accent. Where pictures cannot be drawn the same shapes
  are cells filled in their colour and the marks are coloured signs.

- **Opening it costs one action** (later the same day). A row under the
  rail's title is its button, with the counts of agents waiting, finished
  and working. And a global shortcut, not one terminal's: the owner did not
  want a Ghostty key binding, since the TUI is not always in Ghostty, but a
  command any key tool can run — `attache-tui --dashboard`, bound in their
  HyperCapsLock. It signals the TUI looked at last (SIGUSR2) and brings its
  terminal app forward; pressed again with the dashboard up in front of
  the person, it puts it away.

- **A board, cards led by the title** (third pass, same day, from a
  screenshot of the real thing). Rows of cards left nothing to run the eye
  down, and every card opened with its repository's name — the same on
  five cards at once — with the agent's picture, two kinds across
  seventeen cards, as the big icon. Now: a column per tag (one column for
  a tag name on every host), the window's name first in bold, the
  project's own picture from the rail on the left and the project's name
  under the title, the agent's picture small at the end of that line. No
  model and no "Idle" on a card; only one that is working, waiting or done
  carries a colour. The waiting band is left out when nobody waits, and
  the hosts' state sits at the top right. On a light scheme cards are
  white with a hairline and a soft shadow on a grey column.

The HTML mockup the owner looked at was a scratch file and is not kept.

## Still to come

1. attache-host adds to each `agents --watch` row the last turn's numbers
   (time, cost, files, lines added and removed) and, for an agent waiting on
   the person, its question, options and screen fingerprint — so the shelf
   carries the numbers and the waiting band can answer an approval in place
   through `attache-host input --key … --if approval:…`, with no new process.
2. A reply typed on the dashboard without going to the window
   (`attache-host input --text … --enter`).
3. The game parts: a prompt-cache countdown on idle cards, a moment when the
   shelf is emptied, and a day's numbers (finished today, how fast the person
   answers, what a warm cache saved). Nothing rewards spending tokens.
4. Maybe the map view, if the owner wants it after using the workshop.
