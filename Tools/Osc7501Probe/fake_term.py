#!/usr/bin/env python3
"""A stand-in terminal: runs a program on a pty, answers its terminal
queries (OSC 7501 ; ? answered "supported"), and records every OSC / APC /
DCS sequence it writes, OSC 7501 reports parsed, plus the screen as text.

Needs pyte (a terminal screen emulator, pure Python) for screen.txt:
    python3 -m venv venv && venv/bin/pip install pyte

usage: venv/bin/python fake_term.py <outdir> -- <command...>
Run it in an empty scratch folder, outside tmux. What was measured with
it, and how, is docs/osc-7501-measured.md.
control: write JSON strings, one per line, to <outdir>/ctl (a FIFO); each
is written to the program's pty as keys. The line "QUIT" ends the program.
"""
import base64, fcntl, json, os, pty, select, signal, struct, sys, termios, time
import pyte

COLS, ROWS = 120, 40
out = sys.argv[1]
cmd = sys.argv[sys.argv.index("--") + 1:]
os.makedirs(out, exist_ok=True)
ctl = os.path.join(out, "ctl")
if not os.path.exists(ctl):
    os.mkfifo(ctl)

env = {k: v for k, v in os.environ.items()
       if not (k.startswith("TMUX") or k.startswith("CLAUDE_CODE_") or k in (
           "CLAUDECODE", "TERM_PROGRAM", "TERM_PROGRAM_VERSION", "LC_TERMINAL",
           "LC_TERMINAL_VERSION", "ITERM_SESSION_ID", "KITTY_WINDOW_ID",
           "GHOSTTY_RESOURCES_DIR", "ZELLIJ"))}
env["TERM"] = "xterm-256color"
env["COLORTERM"] = "truecolor"

pid, fd = pty.fork()
if pid == 0:
    os.execvpe(cmd[0], cmd, env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))

screen = pyte.Screen(COLS, ROWS)
stream = pyte.ByteStream(screen)
t0 = time.time()
raw = open(os.path.join(out, "raw.bin"), "wb")
seqlog = open(os.path.join(out, "sequences.jsonl"), "a")
reports = open(os.path.join(out, "reports.jsonl"), "a")
ctl_fd = os.open(ctl, os.O_RDONLY | os.O_NONBLOCK)
ctl_buf = b""
pending = b""  # an escape sequence split across reads


def now():
    return round(time.time() - t0, 3)


def reply(b, why):
    os.write(fd, b)
    seqlog.write(json.dumps({"t": now(), "dir": "reply", "why": why, "bytes": b.decode("latin1")}) + "\n")


def decode64(v):
    try:
        return base64.b64decode(v + "=" * (-len(v) % 4)).decode("utf-8", "replace")
    except Exception as e:
        return f"<bad base64: {e}>"


def on_osc(body):
    num, _, rest = body.partition(";")
    seqlog.write(json.dumps({"t": now(), "dir": "in", "kind": "OSC", "num": num, "body": body[:600]}) + "\n")
    if num == "7501":
        if rest.strip() == "?":
            reply(b"\x1b]7501;?\x1b\\", "7501 query")
            return
        fields = {}
        for pair in rest.split(":"):
            k, _, v = pair.partition("=")
            fields[k.strip()] = v.strip()
        for k in ("msg", "title"):
            if k in fields:
                fields[k + "_decoded"] = decode64(fields[k])
        reports.write(json.dumps({"t": now(), "raw": body, "fields": fields}, ensure_ascii=False) + "\n")
        reports.flush()
    elif num == "11" and rest == "?":
        reply(b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\", "bg colour")
    elif num == "10" and rest == "?":
        reply(b"\x1b]10;rgb:0000/0000/0000\x1b\\", "fg colour")


def on_csi(seq):
    # seq is the whole thing after ESC [
    if seq in ("c", "0c"):
        reply(b"\x1b[?62;22c", "DA1")
    elif seq in (">c", ">0c"):
        reply(b"\x1b[>1;10;0c", "DA2")
    elif seq == "6n":
        reply(f"\x1b[{screen.cursor.y + 1};{screen.cursor.x + 1}R".encode(), "CPR")
    elif seq in (">q", ">0q"):
        reply(b"\x1bP>|fake-term(1.0)\x1b\\", "XTVERSION")
    elif seq == "18t":
        reply(f"\x1b[8;{ROWS};{COLS}t".encode(), "size chars")
    elif seq == "14t":
        reply(f"\x1b[4;{ROWS * 20};{COLS * 10}t".encode(), "size px")
    elif seq == "16t":
        reply(b"\x1b[6;20;10t", "cell px")
    if seq.endswith(("c", "n", "q", "$p", "?u")):
        seqlog.write(json.dumps({"t": now(), "dir": "in", "kind": "CSI-query", "body": seq}) + "\n")


def scan(data):
    """Find OSC/APC/DCS and query CSIs in data; return the unfinished tail."""
    i, n = 0, len(data)
    while i < n:
        j = data.find(b"\x1b", i)
        if j < 0 or j + 1 >= n:
            return data[j:] if j >= 0 else b""
        c = data[j + 1:j + 2]
        if c in (b"]", b"_", b"P"):
            # ends at BEL (OSC only) or ESC \
            k = j + 2
            end = None
            while k < n:
                if data[k] == 0x07 and c == b"]":
                    end, nxt = k, k + 1
                    break
                if data[k] == 0x1b and k + 1 < n and data[k + 1:k + 2] == b"\\":
                    end, nxt = k, k + 2
                    break
                if data[k] == 0x1b and k + 1 >= n:
                    break
                k += 1
            if end is None:
                if n - j > 8192:
                    i = j + 2
                    continue
                return data[j:]
            body = data[j + 2:end].decode("utf-8", "replace")
            if c == b"]":
                on_osc(body)
            else:
                kind = "APC" if c == b"_" else "DCS"
                seqlog.write(json.dumps({"t": now(), "dir": "in", "kind": kind, "body": body[:300]}) + "\n")
            i = nxt
        elif c == b"[":
            k = j + 2
            while k < n and not (0x40 <= data[k] <= 0x7e):
                k += 1
            if k >= n:
                return data[j:]
            on_csi(data[j + 2:k + 1].decode("latin1"))
            i = k + 1
        else:
            i = j + 2
    return b""


last_dump = ""
while True:
    try:
        r, _, _ = select.select([fd, ctl_fd], [], [], 0.3)
    except InterruptedError:
        continue
    if fd in r:
        try:
            data = os.read(fd, 65536)
        except OSError:
            break
        if not data:
            break
        raw.write(data)
        try:
            stream.feed(data)
        except Exception:
            # pyte is only for screen.txt; a sequence it cannot take
            # (tmux's CSI ? n, for one) must not end the recording.
            stream = pyte.ByteStream(screen)
        pending = scan(pending + data)
    if ctl_fd in r:
        chunk = os.read(ctl_fd, 4096)
        if not chunk:
            os.close(ctl_fd)
            ctl_fd = os.open(ctl, os.O_RDONLY | os.O_NONBLOCK)
        ctl_buf += chunk
        while b"\n" in ctl_buf:
            line, ctl_buf = ctl_buf.split(b"\n", 1)
            if line.strip() == b"QUIT":
                os.kill(pid, signal.SIGTERM)
                continue
            keys = json.loads(line)
            seqlog.write(json.dumps({"t": now(), "dir": "keys", "bytes": keys}) + "\n")
            for ch in keys:  # one at a time, as typing
                os.write(fd, ch.encode())
                time.sleep(0.02)
    dump = "\n".join(l.rstrip() for l in screen.display).rstrip()
    if dump != last_dump:
        with open(os.path.join(out, "screen.txt"), "w") as f:
            f.write(f"[t={now()}]\n{dump}\n")
        last_dump = dump
    seqlog.flush()
    raw.flush()

_, status = os.waitpid(pid, 0)
seqlog.write(json.dumps({"t": now(), "dir": "exit", "status": status}) + "\n")
seqlog.close()
reports.close()
