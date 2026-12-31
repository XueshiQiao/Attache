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
- What a tile looks like, after the first build's tiles could not be told
  apart: a card on a darker ground, no borders, headed by its entry on the
  rail — the same picture, name and place. It shows the last question and the
  answer from its beginning, not the conversation's tail. Chosen on the real
  windows (`docs/mockups/grab-grid-data.py`); a one-row heading in the
  project's colour was drawn too, and the owner has not ruled it out.
- Giving a tile the keyboard moves nothing on it.

Three other layouts were drawn and not chosen (one large with the rest in
short, tall columns, busy ones larger): commit ea0bc56 has them.

## How it works

- The last two rows of every tile are kept for the draft and the status line,
  blank until it has the keyboard; the columns its edge is drawn in, and the
  row under it, are kept too. The edge is flush with the heading. The
  cards are as round as the rail's selection (2026-12-31), by a small picture
  in each corner cell; a terminal that cannot lay pictures among its cells
  gets square ones. A draft longer than a row lies over the text instead of pushing it.
  An unsent draft on a tile without the keyboard stays in its row, dim.
- An agent at work, or waiting on the person, shows the end of what it said
  instead of the beginning. Frames, times, figures and Copy are on the page
  itself, a double click away (`tui/src/chat/tile.rs`).
- How many fit: 60 by 18 each with the gaps between, from 1 to 3 each way.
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

## One window open, the rest as cards (2026-12-31, not built yet)

On a wide terminal a double click that fills the content half wastes most of
it: a reply is at most 100 columns wide (`reply_width`) and the owner's
content half is 243. So one window stays open in the middle, as its page is
now, and the tag's windows are cards at its right. On the mockup,
`docs/mockups/tui-grid.html`.

Decided by the owner:

- Two columns of cards beside the middle.
- A click on a card, or on the rail, opens that window in the middle and the
  keyboard with it. Every card stays where it is, the open one's included;
  they never trade places.
- On a wide terminal ▦ opens this at once, not the grid.

Proposed, for the two things the owner asked to have dealt with:

- Many windows: no scrolling and none left out. All cards get lower together,
  the rows left over going to the first ones. From ten rows a card is as it is
  on the grid; below that the question has one row and the answer what is
  left. At 66 rows that is 12 whole cards, 20 with three or four rows of text,
  29 with one or two, and 44 before any is only a name at the bottom. A
  permission whose choices do not fit is not answered on the card: a click
  opens it in the middle.
- The width: two columns of cards from 218 columns of content, one from 162.
  The middle keeps 104 or more, a card 54 or more. Below 162 ▦ opens the grid.
  Once this is open and the content half gets narrower — a tool at the right,
  a wider rail — the cards give way and come back, and the middle never turns
  into the grid by itself. "Grid" and "Cards" at the top right change it by
  hand.

## Not done yet

- Dragging: a window from the rail into a tag's grid gives it that tag, one
  beside a single window makes a temporary grid, and a placeholder dropped on
  a tile trades places with it (which changes the rail's order too). It is on
  the mockup; tagging on a drop is still the owner's to confirm.
- Other hosts. A grid of nine starts eighteen `attache-host` streams, and sshd
  allows ten sessions on one connection by default.
