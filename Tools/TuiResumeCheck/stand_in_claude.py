"""A stand-in Claude for TuiResumeCheck: its session file, its input box, and
`/resume <id>` as Claude Code 2.1.358 does it (measured 2026-12-31): the
screen becomes the other conversation, the session file names it, and neither
transcript gets a word about it. An id that is not there is answered with a
line. Asked for a conversation in ASKS_FIRST (`<id>=<status>-<shape>`, commas
between) it asks "Resume this conversation?" before, which the real one does
for a long one left for long. The words are from its program. It asks only
with a subscription, so neither its layout nor what its session file says
meanwhile was seen: the check has it as attache-host reads a panel, and as it
reads a menu with either status.

    stand_in_claude.py <conversation id> <key log>

Every line sent and every key that is not text goes to the key log, so a
check can say what reached the agent."""

import json
import os
import re
import signal
import sys
import termios
import time
import tty

conversation_id, key_log = sys.argv[1], sys.argv[2]
work_folder = os.path.realpath(os.getcwd())
claude_folder = os.path.join(os.environ["HOME"], ".claude")
session_file = os.path.join(claude_folder, "sessions", f"{os.getpid()}.json")
project_folder = os.path.join(claude_folder, "projects", re.sub(r"[^A-Za-z0-9]", "-", work_folder))
asks_first = dict(one_pair.split("=") for one_pair in os.environ.get("ASKS_FIRST", "").split(",") if one_pair)
status_file = os.environ.get("STATUS_FILE", "")
BOX_RULE = "─" * 70


def write_session(status_text="idle"):
    os.makedirs(os.path.dirname(session_file), exist_ok=True)
    if status_file and os.path.exists(status_file):
        with open(status_file, encoding="utf-8") as open_file:
            status_text = open_file.read().strip()
    session_data = {"pid": os.getpid(), "sessionId": conversation_id, "cwd": work_folder, "status": status_text, "statusUpdatedAt": int(time.time() * 1000)}
    with open(session_file, "w", encoding="utf-8") as open_file:
        json.dump(session_data, open_file)


def note_key(key_text):
    with open(key_log, "a", encoding="utf-8") as open_file:
        open_file.write(key_text + "\n")


def transcript_path(some_id):
    return os.path.join(project_folder, some_id + ".jsonl")


def said_lines():
    if not os.path.exists(transcript_path(conversation_id)):
        return []
    shown_lines = []
    with open(transcript_path(conversation_id), encoding="utf-8") as open_file:
        for record_line in open_file:
            one_record = json.loads(record_line)
            message_content = one_record.get("message", {}).get("content")
            if one_record["type"] == "user" and isinstance(message_content, str):
                shown_lines.append("❯ " + message_content.split("\n")[0])
            elif one_record["type"] == "assistant":
                shown_lines.append("⏺ " + message_content[0].get("text", "Bash"))
    return shown_lines


def draw_screen(typed_text, extra_lines, dialog_shape=""):
    screen_lines = [" ▐▛███▛█   Claude Code v2.1.358", "", *said_lines(), *extra_lines]
    if dialog_shape:
        about_lines = [" This conversation has been inactive for 2d and is 180k tokens long.", ""]
        title_lines = [" Resume this conversation?"]
        ordered_lines = [*title_lines, "", *about_lines] if dialog_shape == "panel" else [*about_lines, *title_lines]
        screen_lines += [BOX_RULE, *ordered_lines]
        screen_lines += [" ❯ 1. Resume from summary (instant, recommended)", "   2. Resume full session as-is", "", " Enter to confirm · Esc to cancel"]
    else:
        screen_lines += [BOX_RULE, f"❯ {typed_text}", BOX_RULE, "  ? for shortcuts"]
    sys.stdout.write("\x1b[H\x1b[2J" + "\r\n".join(screen_lines))
    sys.stdout.flush()


def end_session(*_signal_details):
    if os.path.exists(session_file):
        os.remove(session_file)
    os._exit(0)


def run_session():
    global conversation_id
    signal.signal(signal.SIGHUP, end_session)
    signal.signal(signal.SIGTERM, end_session)
    # The status is set from outside, by a file and this signal.
    signal.signal(signal.SIGUSR1, lambda *_signal_details: write_session())
    tty.setraw(sys.stdin.fileno(), termios.TCSANOW)
    typed_text, extra_lines, asked_for = "", [], ""
    write_session()
    draw_screen(typed_text, extra_lines)
    while True:
        read_text = os.read(sys.stdin.fileno(), 4096).decode("utf-8", "replace")
        if not read_text:
            end_session()
        # A paste arrives between its marks; the stand-in never asked for them.
        for one_key in re.findall(r"\x1b\[[0-9;?]*[A-Za-z~]|\x1b|[^\x1b]", read_text):
            if one_key in ("1", "2", "\r") and asked_for:
                note_key("answered " + one_key.replace("\r", "Enter"))
                conversation_id, asked_for, extra_lines = asked_for, "", []
                write_session()
            elif one_key in ("\r", "\n"):
                sent_text, typed_text = typed_text, ""
                note_key(f"sent {sent_text}")
                wanted_id = sent_text.removeprefix("/resume ").strip()
                if not sent_text.startswith("/resume "):
                    extra_lines = [f"❯ {sent_text}"]
                elif not os.path.exists(transcript_path(wanted_id)):
                    extra_lines = [f"❯ {sent_text}", f"  ⎿  Session {wanted_id} was not found."]
                elif wanted_id in asks_first:
                    asked_for = wanted_id
                    write_session(asks_first[wanted_id].split("-")[0])
                else:
                    # A moment to load it, so the page is seen waiting.
                    time.sleep(0.8)
                    conversation_id, extra_lines = wanted_id, []
                    write_session()
            elif one_key == "\x15":
                typed_text = ""
            elif one_key.startswith("\x1b") or ord(one_key[0]) < 32:
                note_key(f"key {one_key!r}")
            else:
                typed_text += one_key
        draw_screen(typed_text, extra_lines, asks_first[asked_for].split("-")[1] if asked_for else "")


run_session()
