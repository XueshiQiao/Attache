#!/usr/bin/env python3
"""TuiForkCheck: forking a conversation from the TUI's menus, end to end
against the real TUI and attache-host, with TuiResumeCheck's stand-in Claude.

It holds that Fork From Here on a message of the person's opens a copy with
the turns before it, in a window just under its original's, with those words
in the draft and none of them sent; that the copy says what it was forked from
and a click there goes back; that on an answer, to the right, the copy is a
pane beside it with that turn in it and nothing in the draft; that while a
turn is going it is not offered on that turn, and the window's own Fork leaves
the turn out; that before the first message it is a new conversation; and that
the original's file and agent are left as they were.

Everything is scratch: HOME, and two tmux servers with `-L` and
`-f /dev/null`. Build the TUI and run host/build-all.sh first.
`ForkCheck` is the same copies opened by the real Claude.

    Tools/TuiForkCheck/run_check.py [folder for coloured screens]
"""

import os
import signal
import stat
import sys
import tempfile
import time

CHECK_FOLDER = os.path.dirname(os.path.realpath(__file__))
TOOLS_FOLDER = os.path.dirname(CHECK_FOLDER)
REPOSITORY_ROOT = os.path.dirname(TOOLS_FOLDER)
sys.path[:0] = [TOOLS_FOLDER, os.path.join(TOOLS_FOLDER, "ForkCheck")]

from made_turns import SOURCE_ID, write_turns  # noqa: E402
from tmux_check import CheckList, ThrowawayServer, clean_environment, find_cell  # noqa: E402

TUI_PROGRAM = os.environ.get("TUI_PROGRAM", os.path.join(REPOSITORY_ROOT, "tui/target/release/attache-tui"))
STAND_IN = os.path.join(TOOLS_FOLDER, "TuiResumeCheck/stand_in_claude.py")
PAGE_WIDTH, PAGE_HEIGHT = "190", "50"
# `claude` as the copies start it: the stand-in, on the conversation named,
# with that conversation's name as the pane's title, as Claude gives it.
CLAUDE_TEXT = """#!{python_program}
import glob, json, os, sys, uuid
word_list = sys.argv[1:]
wanted_id = word_list[word_list.index("--resume") + 1] if "--resume" in word_list else str(uuid.uuid4())
title_text = "Claude Code"
for file_path in glob.glob(os.path.expanduser("~/.claude/projects/*/") + wanted_id + ".jsonl"):
    for one_record in map(json.loads, open(file_path, encoding="utf-8")):
        title_text = one_record.get("customTitle") or one_record.get("aiTitle") or title_text
sys.stdout.write("\\x1b]2;\u2733 " + title_text + "\\x07")
sys.stdout.flush()
os.execv({python_program!r}, [{python_program!r}, {stand_in!r}, wanted_id, os.path.join({log_folder!r}, wanted_id + ".keys")])
"""


class CheckStopped(Exception):
    pass


def is_alive(process_id):
    try:
        os.kill(process_id, 0)
        return True
    except ProcessLookupError:
        return False


class ForkRun:
    def __init__(self, run_folder, shots_folder):
        self.check_list = CheckList()
        self.shots_folder = shots_folder
        self.home_folder, self.work_folder, self.log_folder = (os.path.join(run_folder, folder_name) for folder_name in ("home", "w", "logs"))
        program_folder = os.path.join(run_folder, "bin")
        for one_folder in (os.path.join(self.home_folder, ".config/attache"), self.work_folder, self.log_folder, program_folder):
            os.makedirs(one_folder)
        self.source_path = write_turns(self.home_folder, self.work_folder)
        with open(self.source_path, encoding="utf-8") as source_file:
            self.source_text = source_file.read()
        self.claude_path = claude_path = os.path.join(program_folder, "claude")
        with open(claude_path, "w", encoding="utf-8") as claude_file:
            claude_file.write(CLAUDE_TEXT.format(python_program=sys.executable, stand_in=STAND_IN, log_folder=self.log_folder))
        os.chmod(claude_path, os.stat(claude_path).st_mode | stat.S_IXUSR)
        self.status_file = os.path.join(run_folder, "status")
        search_path = program_folder + ":" + clean_environment(self.home_folder)["PATH"]
        self.agent_server = ThrowawayServer("attache-tuifork", self.home_folder, PATH=search_path)
        self.page_server = ThrowawayServer("attache-tuifork-page", self.home_folder, COLORTERM="truecolor")
        # The login shell a copy starts in puts the system's folders first.
        with open(os.path.join(self.home_folder, ".zshrc"), "w", encoding="utf-8") as shell_file:
            shell_file.write(f"export PATH='{search_path}'\n")
        with open(os.path.join(self.home_folder, ".config/attache/config.toml"), "w", encoding="utf-8") as config_file:
            config_file.write(f'tmux_socket = "{self.agent_server.socket_name}"\n')
        self.tui_pane, self.tui_pid = "", 0

    def start_all(self):
        window_place = ["-c", self.work_folder]
        stand_in = ["env", f"STATUS_FILE={self.status_file}", self.claude_path, "--resume", SOURCE_ID]
        self.source_pane, self.source_window = self.agent_server.run_tmux(
            "new-session", "-d", "-P", "-F", "#{pane_id} #{window_id}", "-s", "Dev", "-x", "150", "-y", "48", *window_place, *stand_in).split()
        # Below it in the rail, so a copy that lands at the end is seen to.
        self.agent_server.run_tmux("new-window", "-d", "-t", "Dev:1", *window_place, "sleep", "600")
        self.page_server.run_tmux("new-session", "-d", "-s", "hold", "-x", PAGE_WIDTH, "-y", PAGE_HEIGHT, "sleep", "600")
        self.page_server.run_tmux("set-option", "-g", "window-style", "fg=#dcdce0,bg=#15161c")
        page_values = self.page_server.run_tmux(
            "new-session", "-d", "-P", "-F", "#{pane_id} #{pane_pid}", "-s", "page", "-x", PAGE_WIDTH, "-y", PAGE_HEIGHT, "env", "COLORTERM=truecolor", TUI_PROGRAM)
        self.tui_pane, pid_text = page_values.split()
        self.tui_pid = int(pid_text)

    def stop_all(self):
        """The TUI first, and seen gone, before the server it shows."""
        if self.tui_pid:
            self.page_server.press_keys(self.tui_pane, "C-]", "q")
            give_up_at = time.monotonic() + 5
            while is_alive(self.tui_pid) and time.monotonic() < give_up_at:
                time.sleep(0.1)
            if is_alive(self.tui_pid):
                os.kill(self.tui_pid, signal.SIGTERM)
                time.sleep(1)
        self.page_server.stop_server()
        self.agent_server.stop_server()

    # What the checks are made of.

    def page_text(self):
        return self.page_server.screen_text(self.tui_pane)

    def page_shows(self, text_pattern, most_seconds=8.0):
        return self.page_server.wait_for(self.tui_pane, text_pattern, most_seconds)

    def page_lost(self, text_pattern, most_seconds=8.0):
        return self.page_server.wait_for(self.tui_pane, text_pattern, most_seconds, is_gone=True)

    def click_text(self, wanted_text):
        return self.page_server.click_text(self.tui_pane, wanted_text)

    def right_click(self, wanted_text):
        column_number, row_number = find_cell(self.page_text(), wanted_text)
        place_text = f"{column_number + 2};{row_number + 1}"
        self.page_server.type_text(self.tui_pane, f"\x1b[<2;{place_text}M\x1b[<2;{place_text}m")
        return self.page_shows("Copy Path")

    def choose_place(self, menu_label, place_name):
        """A place in a Fork submenu, whose rows have Fork's own symbol: New
        Window is on the window's menu too, with another."""
        self.click_text(menu_label)
        self.page_shows("⑂ Down")
        self.keep_shot(f"menu-{menu_label}-{place_name}".replace(" ", "-"))
        self.click_text("⑂ " + place_name)
        return self.page_lost("Copy Path")

    def check_that(self, what_holds, did_hold, seen_instead=""):
        """Stops at the first failure: each check goes on from the one before."""
        page_rows = [] if did_hold else [screen_row.rstrip() for screen_row in self.page_text().split("\n")]
        if not self.check_list.check_that(what_holds, bool(did_hold), "\n".join([str(seen_instead), *page_rows])):
            raise CheckStopped

    def keep_shot(self, shot_name):
        if self.shots_folder:
            os.makedirs(self.shots_folder, exist_ok=True)
            coloured_text = self.page_server.run_tmux("capture-pane", "-p", "-e", "-t", self.tui_pane)
            with open(os.path.join(self.shots_folder, shot_name + ".ansi"), "w", encoding="utf-8") as shot_file:
                shot_file.write(coloured_text)

    def list_windows(self):
        return self.agent_server.run_tmux("list-windows", "-a", "-F", "#{window_id} #{window_panes}").split("\n")

    def active_window(self):
        return self.agent_server.run_tmux("display-message", "-p", "-t", "Dev:", "#{window_id}")

    def go_to_source(self):
        self.agent_server.run_tmux("select-window", "-t", self.source_window)
        return self.page_shows("answer three") and self.page_shows("Message Claude")

    def set_status(self, status_text):
        with open(self.status_file, "w", encoding="utf-8") as open_file:
            open_file.write(status_text)
        os.kill(int(self.agent_server.run_tmux("display-message", "-p", "-t", self.source_pane, "#{pane_pid}")), signal.SIGUSR1)

    # The checks, each going on from the one before.

    def check_from_prompt(self):
        self.check_that("the page shows the conversation", self.page_shows("Message Claude", 20) and self.page_shows("answer three"))
        self.check_that("a prompt's menu offers it", self.right_click("rewrite it with a regex") and "Fork From Here" in self.page_text())
        self.check_that("in three places", self.choose_place("Fork From Here", "New Window"))
        self.check_that("the copy is in front", self.page_shows("Forked from", 15))
        self.check_that("with the words in its draft", self.page_shows("rewrite it with a regex"))
        self.keep_shot("copy-from-prompt")
        page_text = self.page_text()
        self.check_that("the turns before it and not its own", "answer two" in page_text and "answer three" not in page_text and page_text.count("rewrite it with a regex") == 1)
        self.check_that("and nothing was sent", os.listdir(self.log_folder) == [], os.listdir(self.log_folder))
        window_rows = [screen_row[:34] for screen_row in page_text.split("\n") if "Parser rewrite" in screen_row[:34] or "sleep" in screen_row[:34]]
        self.check_that("its window is just under its original's", len(window_rows) >= 3 and "⑂" not in window_rows[0] and "⑂ Parser" in window_rows[1], window_rows)
        is_under_footer = page_text.rindex("took ") < page_text.index("Forked from")
        self.check_that("and what it was forked from is said under the last turn", is_under_footer and "Forked from “Parser rewrite”" in page_text)
        self.click_text("“Parser rewrite”")
        self.check_that("a click on what it was forked from goes there", self.page_shows("answer three") and self.active_window() == self.source_window)

    def check_from_answer(self):
        self.right_click("answer two")
        self.choose_place("Fork From Here", "Right")
        self.check_that("from an answer, to the right: a pane beside it", self.page_shows("Forked from", 15) and f"{self.source_window} 2" in self.list_windows(), self.list_windows())
        self.keep_shot("copy-to-the-right")
        page_text = self.page_text()
        self.check_that("with that turn in it, and nothing in the draft", page_text.count("answer two") == 2 and page_text.count("answer three") == 1 and page_text.count("rewrite it with a regex") == 1)
        copy_pane = self.agent_server.run_tmux("display-message", "-p", "-t", self.source_window, "#{pane_id}")
        self.agent_server.run_tmux("kill-pane", "-t", copy_pane)
        self.check_that("the original stays when it is closed", copy_pane != self.source_pane and self.page_lost("Forked from"))

    def check_while_working(self):
        self.set_status("busy")
        self.page_shows("working")
        time.sleep(0.5)
        self.right_click("answer three")
        self.check_that("not offered on a turn still going", "this turn is not finished" in self.page_text())
        self.keep_shot("menu-unfinished")
        self.page_server.press_keys(self.tui_pane, "Escape")
        self.page_lost("Copy Path")
        self.right_click("answer two")
        self.check_that("but on one before it", "this turn is not finished" not in self.page_text() and "Fork From Here" in self.page_text())
        self.page_server.press_keys(self.tui_pane, "Escape")
        self.page_lost("Copy Path")
        self.set_status("idle")

    def check_first_prompt(self):
        time.sleep(0.5)
        self.right_click("ask one")
        self.choose_place("Fork From Here", "New Window")
        self.check_that("before the first message: a new conversation", self.page_lost("answer three") and self.page_shows("Nothing said yet", 15))
        self.check_that("with the words in its draft", self.page_shows("ask one"))
        self.go_to_source()

    def check_window_menu(self):
        self.right_click("answer one")
        self.choose_place("⑂ Fork  ", "New Window")
        self.check_that("the window's Fork copies all of it", self.page_shows("Forked from", 15) and self.page_shows("answer three"))
        self.check_that("under a name of its own", self.page_shows("⑂ Parser rewrite [23]"))
        self.keep_shot("copy-of-all")

    def check_original(self):
        with open(self.source_path, encoding="utf-8") as source_file:
            self.check_that("the original's file is as it was", source_file.read() == self.source_text)
        self.check_that("and no key reached any agent", os.listdir(self.log_folder) == [], os.listdir(self.log_folder))


def run_checks():
    with tempfile.TemporaryDirectory(prefix="attache-tuifork.", dir="/tmp", ignore_cleanup_errors=True) as run_folder:
        fork_run = ForkRun(os.path.realpath(run_folder), sys.argv[1] if len(sys.argv) > 1 else "")
        try:
            fork_run.start_all()
            fork_run.check_from_prompt()
            fork_run.check_from_answer()
            fork_run.check_while_working()
            fork_run.check_first_prompt()
            fork_run.check_window_menu()
            fork_run.check_original()
        except CheckStopped:
            pass
        finally:
            fork_run.stop_all()
        return fork_run.check_list.exit_code()


if __name__ == "__main__":
    sys.exit(run_checks())
