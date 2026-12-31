#!/usr/bin/env python3
"""ResumeCheck: `attache-host conversations` and `attache-host resume` against
the real Claude Code and the real agy, each in a pane of a throwaway `-L`
server. It holds that the list is the one Claude's own /resume shows, title
for title and in its order; that a pick lands and is known to have landed;
that a conversation open in another pane, one that is not there, and a draft
in the box are refused with nothing typed; and that a pane too narrow for the
command on one row takes it.

Claude runs in a HOME of its own with made-up transcripts and no login:
resuming sends nothing to a model. agy needs its login, so it runs as the
person, in this repository's main checkout (which it trusts already), on one
conversation made here with a one-word message and deleted by its id at the
end.

    Tools/ResumeCheck/run_check.py [claude|agy]     (both when not said)

Run it when a new Claude Code or agy comes out, and after host/src/resume.rs.
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time

CHECK_FOLDER = os.path.dirname(os.path.realpath(__file__))
REPOSITORY_ROOT = os.path.dirname(os.path.dirname(CHECK_FOLDER))
sys.path[:0] = [CHECK_FOLDER, os.path.dirname(CHECK_FOLDER)]

from made_transcripts import saved_id, write_transcripts  # noqa: E402
from tmux_check import REAL_HOME, CheckList, ThrowawayServer  # noqa: E402

HOST_PROGRAM = os.environ.get("HOST_PROGRAM", os.path.join(REPOSITORY_ROOT, "host/target/debug/attache-host"))
AGY_PROGRAM = os.path.join(REAL_HOME, ".local/bin/agy")
CLAUDE_PROGRAM = os.path.join(REAL_HOME, ".local/bin/claude")


def ask_host(tmux_server, *host_arguments):
    host_environment = {**tmux_server.environment, "ATTACHE_TMUX_SOCKET": tmux_server.socket_name}
    host_run = subprocess.run([HOST_PROGRAM, *host_arguments], env=host_environment, capture_output=True, text=True, timeout=60)
    return json.loads(host_run.stdout or "{}")


def titles_on_screen(screen_text):
    """A row's title is the line above the one with its age."""
    screen_rows = [screen_row.strip().removeprefix("❯").strip() for screen_row in screen_text.split("\n")]
    return [screen_rows[row_index - 1] for row_index, screen_row in enumerate(screen_rows) if re.match(r"\d+ \w+ ago · ", screen_row)]


def check_claude(check_list):
    with tempfile.TemporaryDirectory(prefix="attache-resumecheck.", dir="/tmp") as run_folder:
        home_folder, work_folder = os.path.join(run_folder, "home"), os.path.join(run_folder, "w")
        os.makedirs(home_folder)
        os.makedirs(work_folder)
        write_transcripts(home_folder, work_folder)
        tmux_server = ThrowawayServer("attache-resumecheck-claude", home_folder)
        try:
            pane_places = ["-x", "110", "-y", "50", "-c", work_folder]
            first_pane = tmux_server.run_tmux("new-session", "-d", "-P", "-F", "#{pane_id}", "-s", "c", *pane_places, f"{CLAUDE_PROGRAM} --no-chrome")
            second_pane = tmux_server.run_tmux("new-window", "-d", "-P", "-F", "#{pane_id}", "-t", "c:1", "-c", work_folder, f"{CLAUDE_PROGRAM} --no-chrome")
            both_started = tmux_server.wait_for(first_pane, "^❯") and tmux_server.wait_for(second_pane, "^❯")
            if not check_list.check_that("Claude starts", both_started, tmux_server.screen_text(first_pane)):
                return
            time.sleep(0.5)
            our_titles = [saved_one["title"] for saved_one in ask_host(tmux_server, "conversations", first_pane)["conversations"]]
            tmux_server.type_text(first_pane, "/resume")
            tmux_server.wait_for(first_pane, "❯ /resume")
            tmux_server.press_keys(first_pane, "Enter")
            tmux_server.wait_for(first_pane, "enter to resume")
            time.sleep(0.5)
            their_titles = titles_on_screen(tmux_server.screen_text(first_pane))
            tmux_server.press_keys(first_pane, "Escape")
            tmux_server.wait_for(first_pane, "^❯")
            time.sleep(0.3)
            check_list.check_that(f"Claude: the list is its own ({len(their_titles)} rows)", their_titles and their_titles == our_titles, (their_titles, our_titles))

            host_answer = ask_host(tmux_server, "resume", first_pane, "--to", saved_id(1))
            has_landed = host_answer.get("resumed") is True and tmux_server.wait_for(first_pane, "two loops are one")
            check_list.check_that("Claude: a pick lands", has_landed, host_answer)
            seen_here = ask_host(tmux_server, "conversations", first_pane)["conversations"][0]
            seen_there = ask_host(tmux_server, "conversations", second_pane)["conversations"][0]
            is_marked = seen_here["here"] and not seen_there["here"] and seen_there["open"]["pane"] == first_pane
            check_list.check_that("Claude: and is marked in the list", is_marked, (seen_here, seen_there))
            host_answer = ask_host(tmux_server, "resume", second_pane, "--to", saved_id(1))
            check_list.check_that("Claude: open in another pane, it is refused", host_answer.get("why") == "open", host_answer)
            host_answer = ask_host(tmux_server, "resume", second_pane, "--to", saved_id(99))
            check_list.check_that("Claude: so is one that is not there", host_answer.get("why") == "no_such_conversation", host_answer)
            tmux_server.type_text(second_pane, "half a thought")
            tmux_server.wait_for(second_pane, "half a thought")
            host_answer = ask_host(tmux_server, "resume", second_pane, "--to", saved_id(2))
            draft_stays = host_answer.get("why") == "draft" and re.search("❯.half a thought", tmux_server.screen_text(second_pane))
            check_list.check_that("Claude: a draft refuses it and stays", draft_stays, host_answer)
            tmux_server.press_keys(second_pane, "C-u")
            time.sleep(0.4)
            tmux_server.run_tmux("resize-window", "-t", "c:1", "-x", "38", "-y", "24")
            time.sleep(0.6)
            host_answer = ask_host(tmux_server, "resume", second_pane, "--to", saved_id(2))
            has_landed = host_answer.get("resumed") is True and tmux_server.wait_for(second_pane, "好的，写好了")
            check_list.check_that("Claude: a narrow pane takes it too", has_landed, host_answer)
        finally:
            tmux_server.stop_server()
            time.sleep(0.5)


def check_agy(check_list):
    listed_trees = subprocess.run(["git", "-C", REPOSITORY_ROOT, "worktree", "list", "--porcelain"], capture_output=True, text=True, timeout=20).stdout
    # The main checkout: a worktree of it would be a folder agy asks about.
    main_checkout = listed_trees.split("\n")[0].removeprefix("worktree ")
    one_word = f"QUINCE{os.getpid()}"
    message_text = f"Reply with the single word {one_word}. No tools."
    subprocess.run([AGY_PROGRAM, "-p", message_text, "--print-timeout", "50s", "--effort", "low"], cwd=main_checkout, capture_output=True, stdin=subprocess.DEVNULL, timeout=60)
    listed_text = subprocess.run([AGY_PROGRAM, "conversations", "list", "--limit", "0"], capture_output=True, text=True, timeout=30).stdout
    made_ids = [listed_row.split()[0] for listed_row in listed_text.split("\n") if one_word in listed_row]
    if not check_list.check_that("agy: a conversation to go back to", len(made_ids) == 1, made_ids):
        return
    tmux_server = ThrowawayServer("attache-resumecheck-agy", REAL_HOME)
    try:
        agy_pane = tmux_server.run_tmux("new-session", "-d", "-P", "-F", "#{pane_id}", "-s", "a", "-x", "110", "-y", "40", "-c", main_checkout, AGY_PROGRAM)
        if not check_list.check_that("agy starts", tmux_server.wait_for(agy_pane, "^>"), tmux_server.screen_text(agy_pane)):
            return
        time.sleep(1)
        listed_count = len(ask_host(tmux_server, "conversations", agy_pane).get("conversations") or [])
        check_list.check_that(f"agy: its conversations here are listed ({listed_count})", listed_count > 0)
        host_answer = ask_host(tmux_server, "resume", agy_pane, "--to", made_ids[0])
        has_landed = host_answer.get("resumed") is True and tmux_server.wait_for(agy_pane, f"^ *{one_word}")
        check_list.check_that("agy: a pick lands", has_landed, host_answer)
        host_answer = ask_host(tmux_server, "resume", agy_pane, "--to", "00000000-0000-0000-0000-000000000009")
        check_list.check_that("agy: one that is not there is refused", host_answer.get("why") == "no_such_conversation", host_answer)
    finally:
        tmux_server.stop_server()
        # By its id, so nothing else can match. An agy still on its way out
        # can hold it: two runs of 2026-12-31 left theirs behind, unsaid.
        clean_command = [AGY_PROGRAM, "conversations", "clean", "--yes", made_ids[0]]
        for _attempt in range(8):
            time.sleep(1)
            clean_run = subprocess.run(clean_command, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=30)
            is_deleted = "Deleted 1 " in clean_run.stdout
            if is_deleted:
                break
        check_list.check_that("agy: and its conversation is deleted again", is_deleted, clean_run.stdout + clean_run.stderr)


def run_checks():
    agent_checks = {"claude": check_claude, "agy": check_agy}
    chosen_names = sys.argv[1:] or list(agent_checks)
    check_list = CheckList()
    check_threads = [threading.Thread(target=agent_checks[agent_name], args=(check_list,)) for agent_name in chosen_names]
    for check_thread in check_threads:
        check_thread.start()
    for check_thread in check_threads:
        check_thread.join()
    return check_list.exit_code()


if __name__ == "__main__":
    sys.exit(run_checks())
