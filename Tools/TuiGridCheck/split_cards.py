"""Windows split into panes, beside the grid's cards: one conversation at a time.

    python3 -I Tools/TuiGridCheck/split_cards.py        (build the TUI first)

A window split into two agents' panes, one of them asking and the other used
last, and a window with an agent beside a plain terminal used last. Its card
is of the agent that asks and a click opens that one; the middle has one page
with a tab for each agent, over the terminal too; its terminal shows every
pane; and without the cards the pages are side by side as before. Every frame
the TUI drew on the way is read too, not only the screen it ended on: none has
two conversations in the middle, or none.

Everything is scratch, as in setup.sh: a HOME of its own and two `-L` servers,
the TUI quit before they are.
"""

import base64
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unicodedata

HERE_FOLDER = os.path.dirname(os.path.realpath(__file__))
ROOT_FOLDER = os.path.dirname(os.path.dirname(HERE_FOLDER))
TUI_BINARY = os.environ.get("BIN", f"{ROOT_FOLDER}/tui/target/release/attache-tui")
HOST_BINARY = f"{ROOT_FOLDER}/host/dist/darwin-{platform.machine().replace('aarch64', 'arm64')}/attache-host"
TMUX_BINARY = shutil.which("tmux")
RAIL_WIDTH = 34
# The owner's content half, 243 by 68, beside a rail of 34.
SCREEN_WIDTH, SCREEN_HEIGHT = 278, 68

run_folder = os.path.realpath(tempfile.mkdtemp(prefix="attache-splitcards.", dir="/tmp"))
home_folder, work_folder = f"{run_folder}/home", f"{run_folder}/w"
# SNAP=<dir>, a new one, keeps the frames.
frame_folder = os.environ.get("SNAP", f"{run_folder}/frames")
SHOWN_SERVER, DRIVER_SERVER = f"attache-splitcards-{os.getpid()}", f"attache-splitcards-driver-{os.getpid()}"
clean_environment = {"HOME": home_folder, "PATH": f"{os.path.dirname(TMUX_BINARY)}:/usr/bin:/bin", "LANG": "en_US.UTF-8", "KEYS": f"{run_folder}/keys"}
failed_checks = []


def run_program(*words, extra_environment=None):
    done = subprocess.run(words, env={**clean_environment, **(extra_environment or {})}, capture_output=True, text=True, timeout=20)
    return done.stdout.rstrip("\n")


def shown_tmux(*words):
    return run_program(TMUX_BINARY, "-u", "-L", SHOWN_SERVER, "-f", "/dev/null", *words)


def driver_tmux(*words):
    return run_program(TMUX_BINARY, "-u", "-L", DRIVER_SERVER, "-f", "/dev/null", *words)


def attache_host(*words):
    return run_program(HOST_BINARY, *words, extra_environment={"ATTACHE_TMUX_SOCKET": SHOWN_SERVER})


def screen_lines():
    return driver_tmux("capture-pane", "-p", "-t", "drv").split("\n")


def cell_width(some_text):
    return sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in some_text)


def split_columns(text_lines):
    """The middle and the cards, cut where the heading's row changes."""
    middle_end = SCREEN_WIDTH - 111
    return [line[RAIL_WIDTH + 1:middle_end] for line in text_lines], [line[middle_end:] for line in text_lines]


def middle_text():
    return "\n".join(split_columns(screen_lines())[0])


def cards_text():
    return "\n".join(split_columns(screen_lines())[1])


def page_count(some_text):
    return some_text.count("Shift+Enter: new line")


def wait_until(is_true, seconds=10.0):
    end_time = time.monotonic() + seconds
    while time.monotonic() < end_time:
        if is_true():
            return True
        time.sleep(0.15)
    return False


def check_that(what_holds, is_true):
    # Given a moment, since a page is drawn a frame or two after a click.
    if wait_until(is_true, 4):
        print(f"ok   {what_holds}")
        return
    failed_checks.append(what_holds)
    screen_path = f"/tmp/splitcards-fail-{len(failed_checks)}.txt"
    with open(screen_path, "w") as screen_file:
        screen_file.write("\n".join(screen_lines()))
    print(f"FAIL {what_holds} ({screen_path})")


def click_text(wanted_text, from_column=0, cells_in=1):
    for row_number, line_text in enumerate(screen_lines()):
        for found in re.finditer(re.escape(wanted_text), line_text):
            column = cell_width(line_text[:found.start()])
            if column >= from_column:
                place = f"{column + 1 + cells_in};{row_number + 1}"
                driver_tmux("send-keys", "-t", "drv", "-l", f"\x1b[<0;{place}M\x1b[<0;{place}m")
                return
    print(f"     (nothing to click: {wanted_text!r})")


def press_command(key_name):
    driver_tmux("send-keys", "-t", "drv", "C-]")
    time.sleep(0.2)
    driver_tmux("send-keys", "-t", "drv", key_name)


def frame_count():
    return sum(name.startswith("frame-") for name in os.listdir(frame_folder))


def frames_since(first_frame):
    """What the middle said in each frame: its questions, by session."""
    told_frames = []
    for frame_number in range(first_frame, frame_count()):
        with open(f"{frame_folder}/frame-{frame_number:05}.json") as frame_file:
            frame_cells = json.load(frame_file)["cells"]
        middle_lines = split_columns(["".join(cell[0] or " " for cell in row) for row in frame_cells])[0]
        told_frames.append((frame_number, tuple(sorted(set(re.findall(r"question (\w+)", " ".join(middle_lines[3:])))))))
    return told_frames


def check_frames(what_holds, first_frame, last_session):
    time.sleep(0.5)
    told_frames = frames_since(first_frame)
    wrong_frames = [told for told in told_frames if len(told[1]) != 1]
    steps_seen = []
    for _, sessions in told_frames:
        if not steps_seen or steps_seen[-1] != sessions:
            steps_seen.append(sessions)
    print(f"     ({len(told_frames)} frames: {' -> '.join('+'.join(s) or 'nothing' for s in steps_seen)})")
    # From the one to the other and nothing between: at most two are seen.
    check_that(what_holds, lambda: bool(told_frames) and not wrong_frames and len(steps_seen) <= 2 and steps_seen[-1] == (last_session,))


def write_conversation(session_name):
    folder_name = re.sub(r"[^A-Za-z0-9]", "-", work_folder)
    transcript_folder = f"{home_folder}/.claude/projects/{folder_name}"
    os.makedirs(transcript_folder, exist_ok=True)
    said_lines = [
        {"type": "user", "uuid": f"u-{session_name}", "sessionId": session_name, "timestamp": "2026-12-30T05:00:00.000Z",
         "message": {"role": "user", "content": f"question {session_name}"}},
        {"type": "assistant", "uuid": f"a-{session_name}", "parentUuid": f"u-{session_name}", "timestamp": "2026-12-30T05:00:20.000Z",
         "message": {"id": f"m-{session_name}", "role": "assistant", "model": "claude-opus-5-6",
                     "content": [{"type": "text", "text": f"answer {session_name}"}]}},
    ]
    with open(f"{transcript_folder}/{session_name}.jsonl", "w") as transcript_file:
        transcript_file.writelines(json.dumps(line) + "\n" for line in said_lines)


def claude_command(session_name, state_name):
    write_conversation(session_name)
    return [f"{run_folder}/bin/claude", f"{HERE_FOLDER}/claude.sh", session_name, state_name]


def name_pane(pane_id, pane_name):
    attache_host("rename", pane_id, "--name", base64.b64encode(pane_name.encode()).decode())


def make_window(session_name, state_name):
    where_words = ["new-window", "-d", "-t", "=Main:"] if shown_tmux("list-sessions") else ["new-session", "-d", "-s", "Main", "-x", "200", "-y", "50"]
    made_ids = shown_tmux(*where_words, "-P", "-F", "#{window_id} #{pane_id}", "-c", work_folder, *claude_command(session_name, state_name))
    window_id, pane_id = made_ids.split()
    name_pane(pane_id, f"win-{session_name}")
    attache_host("tag", "window", window_id, "bb22")
    return window_id, pane_id


def split_window(pane_id, *command_words):
    return shown_tmux("split-window", "-h", "-d", "-P", "-F", "#{pane_id}", "-t", pane_id, "-c", work_folder, *command_words)


def active_pane(window_id):
    return shown_tmux("display-message", "-p", "-t", window_id, "#{pane_id}")


def make_home():
    for folder_path in (f"{home_folder}/.config/attache", work_folder, f"{run_folder}/bin", f"{run_folder}/keys", frame_folder):
        os.makedirs(folder_path)
    shutil.copy("/bin/bash", f"{run_folder}/bin/claude")
    subprocess.run(["/usr/bin/codesign", "-s", "-", "-f", f"{run_folder}/bin/claude"], capture_output=True, timeout=20)
    with open(f"{home_folder}/.config/attache/config.toml", "w") as config_file:
        config_file.write(f'tmux_socket = "{SHOWN_SERVER}"\nresume_after_tmux_restart = false\n\n'
                          '[[tag]]\nid = "bb22"\nname = "Dev"\ncolor = "purple"\n')


def is_alive(process_id):
    try:
        os.kill(process_id, 0)
        return True
    except ProcessLookupError:
        return False


def quit_tui(process_id):
    """By the pid tmux gave for it, never by name: the person's own TUI is the same binary."""
    press_command("q")
    if not wait_until(lambda: not is_alive(process_id), 5):
        os.kill(process_id, signal.SIGTERM)
        wait_until(lambda: not is_alive(process_id), 5)


def run_checks():
    make_window("a1", "idle")
    make_window("a2", "busy")
    both_window, first_pane = make_window("b1", "idle")
    asking_pane = split_window(first_pane, *claude_command("b2", "asking"))
    name_pane(asking_pane, "win-b2")
    mixed_window, agent_pane = make_window("c1", "idle")
    shell_pane = split_window(agent_pane, "/bin/sh", "-c", "echo plain terminal; exec sleep 100000")
    shown_tmux("select-pane", "-t", shell_pane)
    panes_before = shown_tmux("list-panes", "-a", "-F", "#{window_id} #{window_index} #{pane_id}")

    driver_tmux("new-session", "-d", "-s", "drv", "-x", str(SCREEN_WIDTH), "-y", str(SCREEN_HEIGHT),
                "/usr/bin/env", f"HOME={home_folder}", "TERM=xterm-256color", "COLORTERM=truecolor",
                f"ATTACHE_TUI_SNAPSHOT={frame_folder}", "ATTACHE_TUI_SNAPSHOT_ALL=1", TUI_BINARY)
    tui_process = int(driver_tmux("display-message", "-p", "-t", "drv", "#{pane_pid}"))
    try:
        wait_until(lambda: any("4 ▦" in line for line in screen_lines()) and page_count("\n".join(screen_lines())) == 1)
        click_text("▦", cells_in=0)
        wait_until(lambda: "make b2" in cards_text() and "answer a1" in middle_text())

        check_that("a split window's card is of the agent that asks, not of the pane used last",
                   lambda: "make b2" in cards_text() and "question b1" not in cards_text() and "1 need" in screen_lines()[0] and active_pane(both_window) == first_pane)
        first_frame = frame_count()
        click_text("2 agents", SCREEN_WIDTH - 111)
        check_that("a click opens that agent, and it alone",
                   lambda: "make b2" in middle_text() and "answer b1" not in middle_text() and page_count(middle_text()) == 1 and active_pane(both_window) == asking_pane)
        check_frames("no frame on the way has two conversations, or none", first_frame, "b2")

        first_frame = frame_count()
        click_text("win-b1", RAIL_WIDTH + 1)
        check_that("a tab over it goes to the other, one page as before",
                   lambda: "answer b1" in middle_text() and "make b2" not in middle_text() and page_count(middle_text()) == 1 and active_pane(both_window) == first_pane)
        check_frames("nor does any frame of that", first_frame, "b1")
        check_that("its card still says that the other one asks", lambda: "make b2" in cards_text())
        check_that("there is nothing to zoom, the page being alone", lambda: "Zoom" not in middle_text())

        press_command("t")
        check_that("its terminal has both panes", lambda: "for shortcuts" in middle_text() and "Esc to cancel" in middle_text() and page_count(middle_text()) == 0)
        press_command("t")
        check_that("and the page comes back alone", lambda: "answer b1" in middle_text() and page_count(middle_text()) == 1)

        first_frame = frame_count()
        click_text("win-c1", SCREEN_WIDTH - 111)
        check_that("beside a plain terminal that was used last, the agent's page is what opens",
                   lambda: "answer c1" in middle_text() and "plain terminal" not in middle_text() and page_count(middle_text()) == 1)
        check_frames("in one step", first_frame, "c1")
        press_command("t")
        check_that("and its terminal has the agent and the plain one", lambda: "plain terminal" in middle_text() and "for shortcuts" in middle_text())
        press_command("t")

        click_text("win-b1")
        wait_until(lambda: "answer b1" in middle_text())
        press_command("w")
        check_that("without the cards the two pages are side by side, as before", lambda: page_count("\n".join(screen_lines())) == 2)
        check_that("tmux's panes are where they were", lambda: shown_tmux("list-panes", "-a", "-F", "#{window_id} #{window_index} #{pane_id}") == panes_before)
    finally:
        quit_tui(tui_process)
    check_that("the TUI quit", lambda: not is_alive(tui_process))


def main():
    make_home()
    try:
        run_checks()
    finally:
        driver_tmux("kill-server")
        shown_tmux("kill-server")
        shutil.rmtree(run_folder)
    print(f"{len(failed_checks)} failed" if failed_checks else "all passed")
    return len(failed_checks)


if __name__ == "__main__":
    sys.exit(main())
