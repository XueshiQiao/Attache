# The TUI's grid: a tag's windows at once

`tui/src/grid.rs`; how to use it is in `tui/README.md`. It was settled on a
mockup first, `docs/mockups/tui-grid.html` (made-up content, real cell sizes).

## Decided by the owner, 2026-12-30

- The windows are only *drawn* together. tmux's windows are not joined, moved
  or resized: `join-pane`, tried on a throwaway server, removes the window it
  takes and resizes its panes.
- Tiles of equal size, laid out by how many there are.
- The grid does not scroll. Nine tiles at most, fewer in a small terminal;
  the windows that do not fit are small placeholders at an edge, for now one
  row at the bottom: a row costs the tiles one line, a column at the right
  would cost every tile width.
- A double click on a tile shows it large; Esc goes back.
- One line says an agent is working (the running turn's edge), in the grid
  and out of it.

Three other layouts were drawn and not chosen (one large with the rest in
short, tall columns, busy ones larger): commit ea0bc56 has them.

## How it works

- How many fit: `across = width / 60`, `down = height / 18`, each from 1 to 3.
  60 by 18 is a guess at the smallest tile worth reading, still to be tried.
- The shape: `columns = ceil(sqrt(n))` within `across`, `rows = ceil(n /
  columns)`. A last row that is not full shares its whole width.
- Which windows get the tiles: the first ones in the rail's order, so there is
  one order and not two. Nothing trades places by itself, whatever an agent's
  state becomes.
- The tile with the keyboard is tmux's current window; the grid keeps no
  selection of its own. Only that tile counts as looked at, so a finished
  agent on another keeps its mark.
- A page is wrapped by the TUI to its tile, so no window is resized. Each has
  its own `follow` and `agents --watch --pane`, kept while one window is shown
  large, so going back starts nothing.
- Esc never stops an agent while there is a grid. The same key goes back from
  a window shown large, and one press more than meant would have stopped the
  agent whose tile has the keyboard.
- A window with no conversation shows its screen, read with `capture-pane`
  through the control client when tmux says it had output: one subscription to
  `#{S:#{W:#{window_id}=#{window_activity} }}`, which covers every session (a
  subscription to a window is told only about the client's own; next-3.9).
  tmux counts output in whole seconds, so each change is read at once and once
  more 1.2 s later.

## Not done yet

- Dragging: a window from the rail into a tag's grid gives it that tag, one
  beside a single window makes a temporary grid, and a placeholder dropped on
  a tile trades places with it (which changes the rail's order too). It is on
  the mockup; tagging on a drop is still the owner's to confirm.
- Other hosts. A grid of nine starts eighteen `attache-host` streams, and sshd
  allows ten sessions on one connection by default.
