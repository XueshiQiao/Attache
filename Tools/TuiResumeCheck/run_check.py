#!/usr/bin/env python3
"""TuiResumeCheck: going back to an earlier conversation from the chat page,
end to end against the real TUI and attache-host, with a stand-in Claude
(stand_in_claude.py) that does `/resume <id>` as the real one does.

It holds that a bare /resume in the draft opens the page's own list and
reaches the agent not at all; that the list says which one is here and which
is open in another window; that a search narrows it; that a pick is sent as
one `/resume <id>` and the page waits, then shows that conversation; that a
`/resume <id>` typed whole leaves no "not confirmed yet" behind; that one open
elsewhere is gone to instead; that Claude's own question before a long one is
shown and answered on the page; that a working agent and one with a draft of
its own are left alone; and that Esc never reaches the agent.

Everything is scratch: HOME, and two tmux servers with `-L` and
`-f /dev/null`. Build the TUI and run host/build-all.sh first.
`ResumeCheck` is the same switch against the real agents.

    Tools/TuiResumeCheck/run_check.py [folder for coloured screens]
"""

import os
import signal
import sys
import tempfile
import time

CHECK_FOLDER = os.path.dirname(os.path.realpath(__file__))
TOOLS_FOLDER = os.path.dirname(CHECK_FOLDER)
REPOSITORY_ROOT = os.path.dirname(TOOLS_FOLDER)
sys.path[:0] = [TOOLS_FOLDER, os.path.join(TOOLS_FOLDER, "ResumeCheck")]

from made_transcripts import saved_id, write_transcripts  # noqa: E402
from tmux_check import CheckList, ThrowawayServer, find_cell  # noqa: E402

TUI_PROGRAM = os.environ.get("TUI_PROGRAM", os.path.join(REPOSITORY_ROOT, "tui/target/release/attache-tui"))
PAGE_WIDTH, PAGE_HEIGHT = "130", "40"


class CheckStopped(Exception):
    pass


class ResumeRun:
    def __init__(self, run_folder, shots_folder):
        self.check_list = CheckList()
        self.shots_folder = shots_folder
        self.home_folder = os.path.join(run_folder, "home")
        self.work_folder = os.path.join(run_folder, "w")
        self.key_log = os.path.join(run_folder, "keys.log")
        self.status_file = os.path.join(run_folder, "status")
        os.makedirs(os.path.join(self.home_folder, ".config/attache"))
        os.makedirs(self.work_folder)
        write_transcripts(self.home_folder, self.work_folder)
        self.agent_server = ThrowawayServer("attache-tuiresume", self.home_folder, ASKS_FIRST=f"{saved_id(6)}=idle-panel,{saved_id(8)}=idle-menu,{saved_id(2)}=waiting-menu", STATUS_FILE=self.status_file)
        self.page_server = ThrowawayServer("attache-tuiresume-page", self.home_folder, COLORTERM="truecolor")
        with open(os.path.join(self.home_folder, ".config/attache/config.toml"), "w", encoding="utf-8") as config_file:
            config_file.write(f'tmux_socket = "{self.agent_server.socket_name}"\n')
        self.tui_pane, self.tui_pid = "", 0

    def start_all(self):
        stand_in = [sys.executable, os.path.join(CHECK_FOLDER, "stand_in_claude.py")]
        window_place = ["-c", self.work_folder]
        self.agent_pane = self.agent_server.run_tmux(
            "new-session", "-d", "-P", "-F", "#{pane_id}", "-s", "Dev", "-x", "120", "-y", "45", *window_place, *stand_in, saved_id(1), self.key_log)
        self.agent_server.run_tmux("new-window", "-d", "-t", "Dev:1", *window_place, *stand_in, saved_id(3), self.key_log + ".other")
        self.page_server.run_tmux("new-session", "-d", "-s", "hold", "-x", PAGE_WIDTH, "-y", PAGE_HEIGHT, "sleep", "600")
        self.page_server.run_tmux("set-option", "-g", "window-style", "fg=#dcdce0,bg=#15161c")
        page_values = self.page_server.run_tmux(
            "new-session", "-d", "-P", "-F", "#{pane_id} #{pane_pid}", "-s", "page", "-x", PAGE_WIDTH, "-y", PAGE_HEIGHT, "env", "COLORTERM=truecolor", TUI_PROGRAM)
        self.tui_pane, pid_text = page_values.split()
        self.tui_pid = int(pid_text)

    def stop_all(self):
        """The TUI first, and seen gone, before the server it shows."""
        if self.tui_pid:
            self.press_keys("C-]", "q")
            give_up_at = time.monotonic() + 5
            while is_alive(self.tui_pid) and time.monotonic() < give_up_at:
                time.sleep(0.1)
            if is_alive(self.tui_pid):
                os.kill(self.tui_pid, signal.SIGTERM)
                time.sleep(1)
        self.page_server.stop_server()
        self.agent_server.stop_server()

    # What the checks are made of.

    def press_keys(self, *key_names):
        self.page_server.press_keys(self.tui_pane, *key_names)

    def type_text(self, typed_text):
        self.page_server.type_text(self.tui_pane, typed_text)
        time.sleep(0.25)

    def page_shows(self, text_pattern, most_seconds=8.0):
        return self.page_server.wait_for(self.tui_pane, text_pattern, most_seconds)

    def page_lost(self, text_pattern, most_seconds=8.0):
        return self.page_server.wait_for(self.tui_pane, text_pattern, most_seconds, is_gone=True)

    def page_text(self):
        return self.page_server.screen_text(self.tui_pane)

    def sent_keys(self):
        if not os.path.exists(self.key_log):
            return []
        with open(self.key_log, encoding="utf-8") as log_file:
            return log_file.read().splitlines()

    def check_that(self, what_holds, did_hold):
        """Stops at the first failure: each check goes on from the one before."""
        page_rows = [] if did_hold else [screen_row.rstrip() for screen_row in self.page_text().split("\n")[-18:]]
        if not self.check_list.check_that(what_holds, bool(did_hold), "\n".join([*page_rows, f"keys: {self.sent_keys()}"])):
            raise CheckStopped

    def keep_shot(self, shot_name):
        if self.shots_folder:
            os.makedirs(self.shots_folder, exist_ok=True)
            coloured_text = self.page_server.run_tmux("capture-pane", "-p", "-e", "-t", self.tui_pane)
            with open(os.path.join(self.shots_folder, shot_name + ".ansi"), "w", encoding="utf-8") as shot_file:
                shot_file.write(coloured_text)

    def open_card(self):
        self.type_text("/resume")
        self.press_keys("Enter")
        return self.page_shows("Resume a conversation")

    def set_status(self, status_text):
        with open(self.status_file, "w", encoding="utf-8") as open_file:
            open_file.write(status_text)
        agent_pid = int(self.agent_server.run_tmux("display-message", "-p", "-t", self.agent_pane, "#{pane_pid}"))
        os.kill(agent_pid, signal.SIGUSR1)

    # The checks, each going on from the one before.

    def check_list_and_pick(self):
        # The composer first: until attache-host has answered, what shows is
        # the agent's own terminal, and typing goes there.
        self.check_that("the page shows the conversation it is on", self.page_shows("Message Claude", 20) and self.page_shows("the two loops are one"))
        self.check_that("a bare /resume opens the list", self.open_card())
        self.page_shows("here now")
        self.keep_shot("list")
        shown_rows = [screen_row for screen_row in self.page_text().split("\n") if "here now" in screen_row or "ago" in screen_row or "another window" in screen_row or "feature/x" in screen_row]
        is_marked = "Tidy the build script" in shown_rows[0] and any("我起的名字" in screen_row and "another window" in screen_row for screen_row in shown_rows)
        self.check_that("it says which is here and which is open elsewhere", is_marked)
        page_text = self.page_text()
        self.check_that("what Claude's list leaves out is not in it", "from a script" not in page_text and "5m check it" not in page_text)
        self.check_that("nothing of that reached the agent", self.sent_keys() == [])
        self.type_text("搜索 feature")
        self.check_that("a search narrows it", self.page_shows("1 of 1") and "newest words" not in self.page_text())
        self.keep_shot("search")
        cursor_text = self.page_server.run_tmux("display-message", "-p", "-t", self.tui_pane, "#{cursor_x} #{cursor_y}")
        column_number, row_number = find_cell(self.page_text(), "⌕")
        expected_place = f"{column_number + 2 + len('搜索') * 2 + len(' feature')} {row_number}"
        self.check_that("the cursor is at the end of the search", cursor_text == expected_place)
        self.press_keys("Enter")
        self.check_that("it waits for the agent", self.page_shows("waiting for the agent to open it"))
        self.keep_shot("resuming")
        self.check_that("then shows the conversation", self.page_shows("找到了") and self.page_lost("Resume a conversation"))
        self.check_that("sent as one command, with no key besides", self.sent_keys() == [f"sent /resume {saved_id(9)}"])

    def check_typed_whole(self):
        self.type_text(f"/resume {saved_id(7)}")
        self.press_keys("Enter")
        self.check_that("a /resume typed with its id is the agent's", self.page_shows("older words"))
        time.sleep(0.5)
        self.check_that("and nothing of it is left waiting to be confirmed", "/resume" not in self.page_text())

    def check_open_elsewhere(self):
        self.open_card()
        self.page_shows("another window")
        self.page_server.click_text(self.tui_pane, "我起的名字")
        self.check_that("a click chooses", self.page_shows("❯ 我起的名字") and self.page_shows("Go to its window"))
        self.page_server.click_text(self.tui_pane, "我起的名字")
        self.check_that("a second one goes to the window it is open in", self.page_shows("The name is yours") and self.page_lost("Resume a conversation"))
        self.press_keys("C-]", "p")
        self.check_that("which left this one as it was", self.page_shows("older words"))

    def check_question(self, asked_how, search_text, answer_key, said_there):
        self.open_card()
        self.page_shows("here now")
        self.type_text(search_text)
        self.page_shows("1 of 1")
        self.press_keys("Enter")
        is_shown = self.page_shows("Resume full session as-is") and self.page_lost("Resume a conversation")
        self.check_that(f"Claude's own question is shown ({asked_how})", is_shown)
        self.keep_shot(f"question-{asked_how.replace(' ', '-')}")
        self.press_keys(answer_key)
        self.check_that("and answered on the page", self.page_shows(said_there) and self.sent_keys()[-1] == f"answered {answer_key}")
        self.check_that("which then takes a message again", self.page_shows("Message Claude"))

    def check_left_alone(self):
        keys_before = self.sent_keys()
        self.set_status("busy")
        time.sleep(0.5)
        self.open_card()
        self.page_shows("here now")
        self.type_text("tidy")
        self.page_shows("1 of 1")
        self.press_keys("Enter")
        self.check_that("a working agent is left alone, and it is said", self.page_shows("The agent is working; resume when its turn ends"))
        self.keep_shot("working")
        self.set_status("idle")
        self.agent_server.type_text(self.agent_pane, "half a thought")
        time.sleep(0.3)
        self.press_keys("Enter")
        self.check_that("so is one with a draft of its own", self.page_shows("There is unsent text in the agent's own input box"))
        self.check_that("which is still there", "❯ half a thought" in self.agent_server.screen_text(self.agent_pane))
        self.press_keys("Escape")
        self.check_that("Esc clears the search first", self.page_shows("type to search"))
        self.press_keys("Escape")
        self.check_that("and then closes the card", self.page_lost("Resume a conversation"))
        self.check_that("no key of all that reached the agent", self.sent_keys() == keys_before)


def is_alive(process_id):
    try:
        os.kill(process_id, 0)
        return True
    except ProcessLookupError:
        return False


def run_checks():
    with tempfile.TemporaryDirectory(prefix="attache-tuiresume.", dir="/tmp", ignore_cleanup_errors=True) as run_folder:
        resume_run = ResumeRun(os.path.realpath(run_folder), sys.argv[1] if len(sys.argv) > 1 else "")
        try:
            resume_run.start_all()
            resume_run.check_list_and_pick()
            resume_run.check_typed_whole()
            resume_run.check_open_elsewhere()
            resume_run.check_question("a panel", "parser", "Enter", "Reviewed")
            resume_run.check_question("a menu while idle", "left for long", "2", "Read all of it")
            resume_run.check_question("a menu while waiting", "列表", "1", "好的，写好了")
            resume_run.check_left_alone()
        except CheckStopped:
            pass
        finally:
            resume_run.stop_all()
        return resume_run.check_list.exit_code()


if __name__ == "__main__":
    sys.exit(run_checks())
