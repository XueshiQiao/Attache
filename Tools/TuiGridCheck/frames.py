"""What each frame of a click on a card had on it, one after another.

    frames.py <snapshot dir> <first> <last> <name of the window opened>

The frames are the TUI's own (`ATTACHE_TUI_SNAPSHOT_ALL`), so none is missed
as one between two looks at the screen would be. In all of them every card is
in its place, and the middle is headed by one window and shows that window's
answer — or, of the plain terminal, its line: never empty, never one's
heading over the other's page, never an agent's own screen.
"""
import json, os, re, sys

where, first, last, opened = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
seen, cards, wrong = [], set(), []
for n in range(max(0, first - 1), last):
    cells = json.load(open(os.path.join(where, f"frame-{n:05}.json")))["cells"]
    side = len(cells[0]) - 111
    text = ["".join(c[0] or " " for c in row) for row in cells]
    # One symbol a cell: what is wide leaves the cell after it empty.
    mid, right = [r[35:side] for r in text], [r[side:] for r in text]
    title = re.findall(r"win-s\d+", mid[1])
    answers = set(re.findall(r"answer s\d+|first line|Ready\.", " ".join(mid)))
    cards.add(" ".join(re.findall(r"win-s\d+", " ".join(right))))
    now = (title[0] if title else None, tuple(sorted(answers)))
    if not seen or seen[-1][0] != now:
        seen.append((now, n))
    if not title or answers != {"first line" if title[0] == "win-s6" else "answer " + title[0][4:]}:
        wrong.append((n, now))
print(f"     ({last - first + 1} frames: " + " -> ".join(f"{t}" for (t, _), _ in seen) + f"; {len(cards)} set of cards)")
for n, now in wrong[:5]:
    print(f"     frame {n}: {now}")
sys.exit(bool(wrong) or len(cards) != 1 or seen[-1][0][0] != opened)
