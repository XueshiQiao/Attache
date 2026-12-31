#!/usr/bin/env python3
"""ForkCheck: `attache-host fork` against the real Claude Code, in panes of a
throwaway `-L` server. It holds that Claude opens the copies written for it:
the turns before a prompt and not the prompt, whole turns up to an answer, all
of them, and a new conversation when nothing was said before; that a copy has
a name of its own, the effort the original was on, and the window's tags; that
the pane it was made from keeps its conversation; and that a copy of a copy
works.

Claude runs in a HOME of its own with a made-up transcript and no login, so
nothing reaches a model. That a copy reads the original's prompt cache was
measured once with a login (docs/fork-conversation.md).

    Tools/ForkCheck/run_check.py

Run it when a new Claude Code comes out, and after host/src/fork.rs.
"""

import json
import os
import subprocess
import sys
import tempfile
import time

CHECK_FOLDER = os.path.dirname(os.path.realpath(__file__))
REPOSITORY_ROOT = os.path.dirname(os.path.dirname(CHECK_FOLDER))
sys.path[:0] = [CHECK_FOLDER, os.path.dirname(CHECK_FOLDER)]

from made_turns import SOURCE_ID, project_folder, record_id, write_turns  # noqa: E402
from tmux_check import REAL_HOME, CheckList, ThrowawayServer  # noqa: E402

HOST_PROGRAM = os.environ.get("HOST_PROGRAM", os.path.join(REPOSITORY_ROOT, "host/target/debug/attache-host"))
CLAUDE_PROGRAM = os.path.join(REAL_HOME, ".local/bin/claude")
EVERY_WORD = ["ask one", "answer one", "ask two", "answer two", "rewrite it with a regex", "answer three"]


def run_checks():
    check_list = CheckList()
    with tempfile.TemporaryDirectory(prefix="attache-forkcheck.", dir="/tmp", ignore_cleanup_errors=True) as run_folder:
        home_folder, work_folder = os.path.join(run_folder, "home"), os.path.join(run_folder, "w")
        os.makedirs(home_folder)
        os.makedirs(work_folder)
        source_path = write_turns(home_folder, work_folder)
        with open(source_path, encoding="utf-8") as source_file:
            source_lines = source_file.read().splitlines()
        tmux_server = ThrowawayServer("attache-forkcheck", home_folder)

        def ask_host(*host_arguments):
            host_environment = {**tmux_server.environment, "ATTACHE_TMUX_SOCKET": tmux_server.socket_name}
            host_run = subprocess.run([HOST_PROGRAM, *host_arguments], env=host_environment, capture_output=True, text=True, timeout=30)
            return json.loads(host_run.stdout or "{}")

        def words_shown(pane_id):
            screen_text = tmux_server.screen_text(pane_id)
            return [one_word for one_word in EVERY_WORD if one_word in screen_text]

        def check_copy(what_holds, host_answer, wanted_words):
            new_pane = host_answer.get("pane") or "%999"
            has_opened = host_answer.get("forked") is True and tmux_server.wait_for(new_pane, "⏺ " + wanted_words[-1], 25)
            shown_words = words_shown(new_pane)
            check_list.check_that(what_holds, has_opened and shown_words == wanted_words, (host_answer, shown_words))

        try:
            pane_places = ["-x", "200", "-y", "100", "-c", work_folder]
            source_pane = tmux_server.run_tmux("new-session", "-d", "-P", "-F", "#{pane_id}", "-s", "c", *pane_places, f"{CLAUDE_PROGRAM} --no-chrome --verbose --resume {SOURCE_ID}")
            if not check_list.check_that("Claude opens the made-up conversation", tmux_server.wait_for(source_pane, "⏺ answer three", 25), tmux_server.screen_text(source_pane)):
                return check_list.exit_code()
            window_id, session_id = tmux_server.run_tmux("display-message", "-p", "-t", source_pane, "#{window_id} #{session_id}").split()
            tag_id = ask_host("tag", "save", "--name", "RGV2", "--color", "blue").get("id", "")
            ask_host("tag", "window", window_id, tag_id)

            # All at once: each starts a Claude, and none waits for another.
            before_third = ask_host("fork", source_pane, "--before", record_id(5), "--window", session_id)
            through_tool = ask_host("fork", source_pane, "--through", record_id(6) + "-0", "--window", session_id)
            through_second = ask_host("fork", source_pane, "--through", record_id(4) + "-0", "--down")
            before_first = ask_host("fork", source_pane, "--before", record_id(1), "--window", session_id)
            check_copy("before a prompt: the turns before it, and not the prompt", before_third, EVERY_WORD[:4])
            check_list.check_that("which is answered as the draft", before_third.get("draft") == "rewrite it with a regex", before_third)
            check_copy("on a tool step: its whole turn", through_tool, EVERY_WORD)
            check_copy("on an earlier answer, below: up to it", through_second, EVERY_WORD[:4])
            is_below = through_second.get("window") == window_id and tmux_server.run_tmux("display-message", "-p", "-t", through_second.get("pane") or "%999", "#{pane_top}") not in ("", "0")
            check_list.check_that("in the same window", is_below, through_second)
            is_fresh = before_first.get("conversation") is None and before_first.get("draft") == "ask one" and tmux_server.wait_for(before_first.get("pane") or "%999", "^❯", 25)
            check_list.check_that("before the first prompt: a new conversation", is_fresh and not words_shown(before_first["pane"]), before_first)

            command_line = before_third.get("command", "")
            check_list.check_that("started as the original was, on the effort it is on", "--verbose" in command_line and "--effort low" in command_line and SOURCE_ID not in command_line, command_line)
            has_name = tmux_server.wait_for(before_third["pane"], "⑂ Parser rewrite")
            pane_titles = [tmux_server.run_tmux("display-message", "-p", "-t", host_answer["pane"], "#{pane_title}") for host_answer in (before_third, through_tool, through_second)]
            check_list.check_that("each copy has a name of its own", has_name and all("⑂ Parser rewrite" in pane_title for pane_title in pane_titles) and len(set(pane_titles)) == 3, pane_titles)
            window_cards = ask_host("cards")
            check_list.check_that("and a window the original's tags", json.dumps(window_cards).count(tag_id) >= 3 if tag_id else False, window_cards)

            copy_path = os.path.join(project_folder(home_folder, work_folder), str(before_third.get("conversation")) + ".jsonl")
            with open(copy_path, encoding="utf-8") as copy_file:
                copied_messages = [json.loads(copy_line)["message"] for copy_line in copy_file if '"forkedFrom"' in copy_line]
            source_messages = [json.loads(source_line)["message"] for source_line in source_lines[:4]]
            check_list.check_that("no message differs by a byte", json.dumps(copied_messages) == json.dumps(source_messages), copied_messages)
            with open(source_path, encoding="utf-8") as source_file:
                lines_now = source_file.read().splitlines()
            check_list.check_that("the original's file has what it had", lines_now[: len(source_lines)] == source_lines)
            source_agent = ask_host("agents", "--pane", source_pane)
            check_list.check_that("and its pane is still on it", SOURCE_ID in json.dumps(source_agent), source_agent)
            copy_of_copy = ask_host("fork", before_third["pane"], "--window", session_id)
            check_copy("a copy of a copy", copy_of_copy, EVERY_WORD[:4])
            check_list.check_that("a message that is not there is refused", ask_host("fork", source_pane, "--before", "nothing").get("why") == "no_such_message")
        finally:
            tmux_server.stop_server()
            time.sleep(0.5)
    return check_list.exit_code()


if __name__ == "__main__":
    sys.exit(run_checks())
