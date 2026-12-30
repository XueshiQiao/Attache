# The TUI's grid: a tag's windows at once

Not built yet. `docs/mockups/tui-grid.html` is a page to try it on (made-up
content, real cell sizes); this file is what has been settled on it.

## Decided by the owner, 2026-12-30

- The windows are only *drawn* together. tmux's windows are not joined, moved
  or resized: `join-pane`, tried on a throwaway server, removes the window it
  takes and resizes its panes.
- Tiles of equal size, laid out by how many there are.
- The grid does not scroll. Nine tiles at most, fewer in a small terminal;
  the windows that do not fit are small placeholders at an edge.
- A double click on a tile shows it large.

Three other layouts were drawn and not chosen (one large with the rest in
short, tall columns, busy ones larger): commit ea0bc56 has them.

## Proposed, on the mockup, not yet confirmed

- How many fit: `across = min(3, width / 60)`, `down = min(3, height / 18)`.
  60 by 18 is a guess at the smallest tile worth reading, to be tried.
- The shape: `columns = ceil(sqrt(n))` within `across`, `rows = ceil(n /
  columns)`. A last row that is not full shares its whole width.
- The placeholders are one row at the bottom, not a column at the right: a
  row costs the tiles one line, a column would cost every tile width. One
  that needs you comes first and is coloured.
- A click on a placeholder opens it large, Esc goes back; dragging it onto a
  tile trades their places. Nothing trades places by itself, whatever an
  agent's state becomes.
- Which windows get the tiles: the first ones in the rail's order, which a
  trade changes too, so there is one order and not two.
- Dragging a window from the rail into a tag's grid gives it that tag;
  dragging one beside a single window makes a temporary grid.
- A window with no agent shows its terminal, to look at only.
