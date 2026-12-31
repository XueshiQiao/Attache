#!/usr/bin/env python3
"""What the TUI's grid would show right now, for docs/mockups/tui-grid.html.

A design judged on made-up conversations was found to look nothing like the
real thing (the owner, 2026-12-30), so the mockup reads this instead when it
is there. It asks attache-host the way the TUI does, reads nothing else, and
writes tui-grid-data.local.js beside the mockup: real conversations, so the
file is ignored by git and must never be committed. Addresses are masked.

    python3 docs/mockups/grab-grid-data.py [tag name, default Dev] [--all]

--all reads the conversations of every window, not only that tag's.
"""
import base64, json, os, re, select, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

HOST = os.path.expanduser("~/.local/bin/attache-host")
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "tui-grid-data.local.js")
MASKS = [(re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}"), "<email>"),
         (re.compile(r"\b\d{1,3}(?:\.\d{1,3}){3}\b"), "<ip>"),
         (re.compile(r"(?<![\w:])(?:[0-9a-fA-F]{0,4}:){3,7}[0-9a-fA-F]{0,4}(?![\w:])"), "<ipv6>")]


def mask(text):
    for pattern, word in MASKS:
        text = pattern.sub(word, text)
    return text


def ask(*args):
    out = subprocess.run([HOST, *args], capture_output=True, text=True, timeout=30).stdout
    return [json.loads(line) for line in out.splitlines() if line.startswith("{")]


def follow(agent):
    """The conversation's rows and status, as `follow` first sends them."""
    items, status, last = [], {}, time.time()
    p = subprocess.Popen([HOST, "follow", agent["kind"], agent["transcript"]], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1)
    end = time.time() + 6
    while time.time() < end and time.time() - last < 1.2:
        if not select.select([p.stdout], [], [], 0.2)[0]:
            continue
        line = p.stdout.readline()
        if not line:
            break
        last = time.time()
        o = json.loads(line)
        if o["t"] == "items":
            items = items[: o.get("from", 0)] + o["items"]
        elif o["t"] == "status":
            status = o
    p.terminate()
    return items, status


def rows(items):
    """Messages, answers, and the steps between them folded to a count."""
    out, steps, thoughts = [], 0, 0
    def fold():
        nonlocal steps, thoughts
        if steps or thoughts:
            words = ([f"Thought {thoughts}×" if thoughts > 1 else "Thought"] if thoughts else []) + ([f"{steps} step{'s' * (steps > 1)}"] if steps else [])
            out.append({"f": " · ".join(words)})
        steps = thoughts = 0
    for i in items:
        if not i:
            continue
        kind = i.get("type")
        if kind == "user":
            fold()
            at = i.get("at")
            out.append({"u": mask(i["text"].strip())[:1500], "t": time.strftime("%H:%M" if at and time.time() - at < 64800 else "%m-%d %H:%M", time.localtime(at)) if at else "", "at": at})
        elif kind == "agent":
            fold()
            out.append({"a": mask(i["text"].strip())[:6000]})
        elif kind == "thinking":
            thoughts += 1
        elif kind == "tool":
            steps += 1
    fold()
    return out[-24:]


def repository(path):
    at = path
    while at and at != "/":
        head = os.path.join(at, ".git")
        if os.path.exists(head):
            try:
                if os.path.isfile(head):
                    head = open(head).read().split("gitdir:", 1)[1].strip()
                ref = open(os.path.join(head, "HEAD")).read().strip()
                return os.path.basename(at), ref.split("refs/heads/", 1)[-1] if "refs/heads/" in ref else ref[:7]
            except (OSError, IndexError):
                return os.path.basename(at), "main"
        at = os.path.dirname(at)
    return os.path.basename(path) or path, "main"


def picture(path, icons):
    """The deepest folder with an icon wins, as on the rail."""
    best = max((i for i in icons if path == i["folder"] or path.startswith(i["folder"].rstrip("/") + "/")), key=lambda i: len(i["folder"]), default=None)
    if not best:
        return {}
    if not best.get("image"):
        return {"letters": best.get("letters") or best.get("emoji"), "color": best.get("color")}
    with tempfile.TemporaryDirectory() as d:
        small = os.path.join(d, "i.png")
        subprocess.run(["/usr/bin/sips", "-s", "format", "png", "-Z", "96", os.path.expanduser(best["image"]), "--out", small], capture_output=True)
        if not os.path.exists(small):
            return {}
        return {"image": "data:image/png;base64," + base64.b64encode(open(small, "rb").read()).decode()}


def main():
    named = [a for a in sys.argv[1:] if a != "--all"]
    wanted, every = named[0] if named else "Dev", "--all" in sys.argv
    agents, cards, icons = ask("agents"), ask("cards")[0]["panes"], [i for i in ask("icons") if i.get("folder")]
    tags = ask("tags")[0]["tags"]
    order = next((o["order"] for o in ask("restore") if "order" in o), [])
    tag = next(t["id"] for t in tags if t["name"] == wanted)
    listing = subprocess.run(["tmux", "list-windows", "-a", "-F", "#{window_id}\t#{pane_id}\t#{pane_current_path}\t#{pane_current_command}"], capture_output=True, text=True).stdout
    windows = []
    for line in listing.splitlines():
        window, pane, path, command = line.split("\t")
        theirs = [a for a in agents if a["window"] == window]
        agent = next((a for a in theirs if a["pane"] == pane), theirs[0] if theirs else None)
        carried = next((c["tags"] for c in cards if c["window"] == window), [])
        name = next((c["name"] for c in cards if c["pane"] == (agent or {}).get("pane", pane) and c["name"]), None)
        repo, branch = repository(path)
        title = repo if len(theirs) > 1 else name or (agent and (agent.get("topic") or agent["label"])) or command
        windows.append({"id": window, "title": mask(title), "repo": repo, "branch": branch, "tags": carried, "agents": len(theirs), "agent": agent,
                        "kind": agent and agent["kind"], "path": path})
    windows.sort(key=lambda w: order.index(w["id"]) if w["id"] in order else len(order))
    shown = [w for w in windows if (every or tag in w["tags"]) and w["agent"] and w["agent"].get("transcript")]
    with ThreadPoolExecutor(5) as pool:
        talks = dict(zip([w["id"] for w in shown], pool.map(lambda w: follow(w["agent"]), shown)))
    now, out = time.time(), []
    phase = {"needs_you": "ask", "needsYou": "ask", "waiting": "ask", "working": "working", "done": "done", "idle": "idle"}
    for w in windows:
        agent = w.pop("agent") or {}
        items, status = talks.get(w["id"], ([], {}))
        since = agent.get("since") or 0
        since = since / 1000 if since > 1e11 else since
        w.update(phase=phase.get(agent.get("state"), "idle") if agent else "term", secs=int(now - since) if since else 0, rows=rows(items),
                 model=status.get("model"), effort=status.get("effort"), ctx=status.get("context_percent"), cost=status.get("cost_usd"), warm=status.get("cache_warm"),
                 icon=picture(w.pop("path"), icons))
        out.append(w)
    data = {"tag": tag, "tags": tags, "windows": out}
    with open(OUT, "w") as f:
        f.write("window.GRID_DATA = " + json.dumps(data, ensure_ascii=False).replace("</", "<\\/") + ";\n")
    print(f"{len(out)} windows, {len(shown)} with their conversation ({wanted}), {os.path.getsize(OUT) // 1024} KB")
    print("states:", {p: sum(w["phase"] == p for w in out) for p in ("ask", "working", "done", "idle", "term")},
          "| rows per conversation:", [len(w["rows"]) for w in out if w["rows"]], "| pictures:", sum("image" in w["icon"] for w in out))


main()
