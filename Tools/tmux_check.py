"""What the Python checks under Tools/ share: a tmux server of their own, and
a list of what held.

Every tmux command carries `-L <own socket>` and `-f /dev/null`, whichever one
happens to start the server (AGENTS.md, "Verifying a change"), and an
environment of its own: what an agent this was started from has set would
otherwise reach the program under test."""

import os
import re
import shutil
import subprocess
import time
import unicodedata

TMUX_PROGRAM = shutil.which("tmux") or "/opt/homebrew/bin/tmux"
REAL_HOME = os.path.expanduser("~")


def clean_environment(home_folder, **more_values):
    search_path = [os.path.dirname(TMUX_PROGRAM), "/usr/bin", "/bin", "/usr/sbin", os.path.join(REAL_HOME, ".local/bin")]
    base_values = {
        "HOME": home_folder,
        "USER": os.environ.get("USER", "someone"),
        "PATH": ":".join(search_path),
        "TERM": "xterm-256color",
        "LANG": "en_US.UTF-8",
        "SHELL": "/bin/zsh",
    }
    return {**base_values, **more_values}


class ThrowawayServer:
    def __init__(self, socket_name, home_folder, **more_values):
        self.socket_name = f"{socket_name}-{os.getpid()}"
        self.environment = clean_environment(home_folder, **more_values)

    def run_tmux(self, *tmux_arguments):
        command_line = [TMUX_PROGRAM, "-u", "-L", self.socket_name, "-f", "/dev/null", *tmux_arguments]
        return subprocess.run(command_line, env=self.environment, capture_output=True, text=True, timeout=20).stdout.rstrip("\n")

    def screen_text(self, pane_id):
        return self.run_tmux("capture-pane", "-p", "-J", "-t", pane_id)

    def wait_for(self, pane_id, text_pattern, most_seconds=15.0, is_gone=False):
        """Whether the pane came to show this (or, `is_gone`, no longer to)."""
        give_up_at = time.monotonic() + most_seconds
        while time.monotonic() < give_up_at:
            is_shown = bool(re.search(text_pattern, self.screen_text(pane_id), re.MULTILINE))
            if is_shown != is_gone:
                return True
            time.sleep(0.05)
        return False

    def type_text(self, pane_id, typed_text):
        self.run_tmux("send-keys", "-t", pane_id, "-l", "--", typed_text)

    def press_keys(self, pane_id, *key_names):
        for key_name in key_names:
            self.run_tmux("send-keys", "-t", pane_id, key_name)
            time.sleep(0.12)

    def click_text(self, pane_id, wanted_text):
        """A left click on the first place this text is, as an SGR report."""
        text_cell = find_cell(self.screen_text(pane_id), wanted_text)
        if text_cell:
            column_number, row_number = text_cell
            place_text = f"{column_number + 1};{row_number + 1}"
            self.type_text(pane_id, f"\x1b[<0;{place_text}M\x1b[<0;{place_text}m")
            time.sleep(0.2)
        return bool(text_cell)

    def stop_server(self):
        self.run_tmux("kill-server")


def find_cell(screen_text, wanted_text):
    """The (column, row) of a text's first cell, from 0; a wide character
    takes two columns."""
    for row_number, screen_row in enumerate(screen_text.split("\n")):
        text_index = screen_row.find(wanted_text)
        if text_index >= 0:
            text_before = screen_row[:text_index]
            return sum(2 if unicodedata.east_asian_width(one_char) in "WF" else 1 for one_char in text_before), row_number
    return None


class CheckList:
    def __init__(self):
        self.failed_count = 0

    def check_that(self, what_holds, did_hold, seen_instead=""):
        print(("ok   " if did_hold else "FAIL ") + what_holds, flush=True)
        if not did_hold:
            self.failed_count += 1
            if seen_instead:
                print("     " + str(seen_instead).replace("\n", "\n     "), flush=True)
        return did_hold

    def exit_code(self):
        print("all passed" if self.failed_count == 0 else f"{self.failed_count} failed")
        return min(self.failed_count, 1)
