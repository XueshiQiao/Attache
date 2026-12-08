# The agents dashboard

`Ctrl-] a` in the TUI. What the owner decided, and what is still to come.

## Decided (2026-12-08)

- **A page of the TUI, not a program of its own.** Everything it needs — each
  host's `agents --watch`, the host/session/window lists, selecting a window,
  `attache-cli input` — the TUI already has; a separate program would start a
  second watch per host and have to drive the TUI to switch windows.
- **It covers the rail and the content half.** The dashboard lists every
  window itself, so a rail beside it would say everything twice, and the
  workshop needs the width.
- **The workshop metaphor**, chosen over a map of islands and over pets: host,
  then tmux session, then one card per window with an agent in it. The card's
  worker is the agent's state (hammering, hand up, holding a parcel, asleep).
- **Sessions are shown.** The first mockup grouped cards by host only and the
  owner asked for the session level.
- **The shelf can be turned off** (`d`): the owner was not sure it is needed,
  so both are there to try. Off, finished cards are found in place and `n`
  goes to the newest.
- **Usage is on the page**, the rail's own usage block in a box beside the
  waiting band.
- **Not looked at while covered**: a finished agent in the window under the
  dashboard is not reported `seen` until the dashboard is put away.

The HTML mockup the owner looked at was a scratch file and is not kept.

## Still to come

1. attache-cli adds to each `agents --watch` row the last turn's numbers
   (time, cost, files, lines added and removed) and, for an agent waiting on
   the person, its question, options and screen fingerprint — so the shelf
   carries the numbers and the waiting band can answer an approval in place
   through `attache-cli input --key … --if approval:…`, with no new process.
2. A reply typed on the dashboard without going to the window
   (`attache-cli input --text … --enter`).
3. The game parts: a prompt-cache countdown on idle cards, a moment when the
   shelf is emptied, and a day's numbers (finished today, how fast the person
   answers, what a warm cache saved). Nothing rewards spending tokens.
4. Maybe the map view, if the owner wants it after using the workshop.
