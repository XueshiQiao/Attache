#!/usr/bin/env python3
"""TuiAskCheck: a question from outside Attaché (`attache-host ask`), end to
end against the real TUI and attache-host, with TuiResumeCheck's stand-in
Claude.

It holds that `ask --draft --show` puts a new window in front with what was
selected in the page's draft and nothing of it sent; that a question typed
after it goes to the agent in one message with it; that without `--show` the
window in front stays, and `attache-host show` brings the new one, from the
dashboard too; that words which could not be sent come into the page that is
open, with why; and that a TUI whose terminal is in the background leaves them
for when it is looked at.

Everything is scratch: HOME, and two tmux servers with `-L` and
`-f /dev/null`. Build the TUI and run host/build-all.sh first.

    Tools/TuiAskCheck/run_check.py [folder for coloured screens]
"""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import time

CHECK_FOLDER = os.path.dirname(os.path.realpath(__file__))
TOOLS_FOLDER = os.path.dirname(CHECK_FOLDER)
fork_spec = importlib.util.spec_from_file_location("fork_check", os.path.join(TOOLS_FOLDER, "TuiForkCheck/run_check.py"))
fork_check = importlib.util.module_from_spec(fork_spec)
fork_spec.loader.exec_module(fork_check)

FOCUS_LOST, FOCUS_GAINED = "\x1b[O", "\x1b[I"


class AskRun(fork_check.ForkRun):
    def run_host(self, *host_words, stdin_text=""):
        """attache-host as another app starts it: outside tmux."""
        host_environment = {**self.agent_server.environment, "ATTACHE_TMUX_SOCKET": self.agent_server.socket_name}
        host_program = os.path.join(self.home_folder, ".local/bin/attache-host")
        host_answer = subprocess.run([host_program, *host_words], input=stdin_text, env=host_environment, cwd="/", capture_output=True, text=True, timeout=90)
        try:
            return json.loads(host_answer.stdout)
        except ValueError:
            return {"exit": host_answer.returncode, "stdout": host_answer.stdout, "stderr": host_answer.stderr}

    def ask_draft(self, selected_text, *more_words):
        return self.run_host("ask", "--json", "--draft", "--text", "-", "--folder", self.work_folder, "--agent", "claude", *more_words, stdin_text=selected_text)

    def heard_text(self):
        all_text = ""
        for file_name in sorted(os.listdir(self.log_folder)):
            with open(os.path.join(self.log_folder, file_name), encoding="utf-8") as log_file:
                all_text += log_file.read()
        return all_text

    def leave_words(self, pane_id, message_text, why_unsent):
        """What `ask deliver` leaves when the agent would not take it."""
        server_id = self.agent_server.run_tmux("display-message", "-p", "#{start_time}-#{pid}")
        state_folder = os.path.join(self.home_folder, ".local/state/attache")
        waiting_words = {"server_id": server_id, "pane_id": pane_id, "agent_kind": "claude", "message_text": message_text,
                         "is_draft": True, "why_unsent": why_unsent, "asked_at": int(time.time())}
        with open(os.path.join(state_folder, "ask/left0001.json"), "w", encoding="utf-8") as words_file:
            json.dump(waiting_words, words_file)
        with open(os.path.join(state_folder, "ask.changed.new"), "w", encoding="utf-8") as changed_file:
            changed_file.write("1")
        os.replace(os.path.join(state_folder, "ask.changed.new"), os.path.join(state_folder, "ask.changed"))

    def check_shown_draft(self):
        self.check_that("the page shows the conversation", self.page_shows("Message Claude", 20) and self.page_shows("answer three"))
        asked_answer = self.ask_draft("the model beats it's rival by $20\nsecond line", "--name", "Asked", "--url", "https://example.com/status/1", "--show")
        self.check_that("a window is opened and shown", asked_answer.get("opened") and asked_answer.get("shown"), asked_answer)
        self.check_that("it is in front", self.page_lost("answer three") and self.active_window() == asked_answer["window"], asked_answer)
        self.check_that("with what was selected in its draft", self.page_shows("second line", 20) and self.page_shows("Source: https://example.com/status/1"))
        self.keep_shot("shown-draft")
        time.sleep(1)
        self.check_that("and nothing sent", self.heard_text() == "", self.heard_text())
        self.page_server.type_text(self.tui_pane, "is this true?")
        self.page_shows("is this true")
        self.page_server.press_keys(self.tui_pane, "Enter")
        give_up_at = time.monotonic() + 10
        while "is this true?" not in self.heard_text() and time.monotonic() < give_up_at:
            time.sleep(0.1)
        heard_text = self.heard_text()
        self.check_that("the question typed after it goes with it", "is this true?" in heard_text and "beats it's rival by $20" in heard_text and "second line" in heard_text, heard_text)

    def check_shown_later(self):
        self.go_to_source()
        asked_answer = self.ask_draft("another claim")
        time.sleep(1.5)
        self.check_that("without --show the window in front stays", self.active_window() == self.source_window and "answer three" in self.page_text(), asked_answer)
        self.page_server.press_keys(self.tui_pane, "C-]", "a")
        self.check_that("the dashboard is up", self.page_lost("Message Claude"))
        show_answer = self.run_host("show", asked_answer["window"])
        self.check_that("show brings it, from the dashboard too", self.page_shows("another claim", 20) and self.active_window() == asked_answer["window"], show_answer)
        self.keep_shot("shown-later")
        return asked_answer["pane"]

    def check_unsent(self, pane_id):
        self.page_server.type_text(self.tui_pane, FOCUS_LOST)
        time.sleep(0.5)
        self.leave_words(pane_id, "a question it was not told", "question")
        time.sleep(2)
        self.check_that("a TUI in the background leaves the words", "a question it was not told" not in self.page_text())
        self.page_server.type_text(self.tui_pane, FOCUS_GAINED)
        self.check_that("and has them once it is looked at", self.page_shows("a question it was not told"))
        self.check_that("with why they were not sent", self.page_shows("Not sent, and left in the draft"))
        self.keep_shot("not-sent")
        page_text = self.page_text()
        self.check_that("once, before what was there", page_text.count("a question it was not told") == 1 and page_text.index("a question it was not told") < page_text.index("another claim"))


def run_checks():
    with tempfile.TemporaryDirectory(prefix="attache-tuiask.", dir="/tmp", ignore_cleanup_errors=True) as run_folder:
        ask_run = AskRun(os.path.realpath(run_folder), sys.argv[1] if len(sys.argv) > 1 else "")
        try:
            ask_run.start_all()
            ask_run.check_shown_draft()
            ask_run.check_unsent(ask_run.check_shown_later())
        except fork_check.CheckStopped:
            pass
        finally:
            ask_run.stop_all()
        return ask_run.check_list.exit_code()


if __name__ == "__main__":
    sys.exit(run_checks())
