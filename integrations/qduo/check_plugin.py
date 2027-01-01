#!/usr/bin/env python3
"""Runs the QDuo plugin's actions through QDuo's own `cli plugin run`, with a
stand-in attache-host that writes down what it was given, and checks that.
Nothing is opened in Attaché and no QDuo window is shown. The menus need a QDuo
newer than 26.12.44; with that one their checks fail and the others hold.

    integrations/qduo/check_plugin.py [path of QDuo's executable]
"""

import json
import os
import subprocess
import sys
import tempfile

PLUGIN_FOLDER = os.path.join(os.path.dirname(os.path.realpath(__file__)), "org.attache.ask")
QDUO_PROGRAM = sys.argv[1] if len(sys.argv) > 1 else "/Applications/QDuo.app/Contents/MacOS/QDuo"
OPENED = {"opened": True, "window": "@31", "pane": "%58", "name": "随手问", "prompt": "sending"}
STAND_IN = """#!{python_program}
import json, sys
if sys.argv[1:] == ["ask", "choices"]:
    print({choices_text!r})
else:
    json.dump({{"arguments": sys.argv[1:], "stdin": sys.stdin.read()}}, open({log_path!r}, "w"))
    print(open({answer_path!r}).read())
"""
CHOICES = {"choices": True, "default_project": "p2",
           "projects": [{"id": "p1", "name": "Notes", "command": "htop", "agent": None},
                        {"id": "p2", "name": "随手问", "command": "claude --permission-mode manual", "agent": "claude"},
                        {"id": "p3", "name": "Flowy", "command": "gemini", "agent": "agy"}],
           "agents": [{"command": "claude", "label": "Claude"}, {"command": "agy", "label": "Antigravity"}]}
SELECTED_TEXT = "it's $20 `id` \"quoted\" $(id)\n第二行"
PAGE_ADDRESS = "https://x.com/someone/status/1?a=1&b=2"
failed_checks = []


def check_that(what_holds, did_hold, seen_instead):
    print(("ok   " if did_hold else "FAIL ") + what_holds, flush=True)
    if not did_hold:
        failed_checks.append(what_holds)
        print("     " + str(seen_instead), flush=True)


def run_action(action_name, host_answer, *more_words, host_choices=CHOICES):
    """What the stand-in was given (None: it was not run), and all QDuo printed."""
    with tempfile.TemporaryDirectory(prefix="attache-plugin.") as home_folder:
        program_folder = os.path.join(home_folder, ".local/bin")
        os.makedirs(program_folder)
        log_path, answer_path = (os.path.join(home_folder, file_name) for file_name in ("log", "answer"))
        with open(answer_path, "w", encoding="utf-8") as answer_file:
            answer_file.write(host_answer if isinstance(host_answer, str) else json.dumps(host_answer))
        host_path = os.path.join(program_folder, "attache-host")
        with open(host_path, "w", encoding="utf-8") as host_file:
            host_file.write(STAND_IN.format(python_program=sys.executable, log_path=log_path, answer_path=answer_path,
                                             choices_text=json.dumps(host_choices, ensure_ascii=False) if host_choices else ""))
        os.chmod(host_path, 0o755)
        call_context = json.dumps({"locale": "zh-Hans", "browser": {"url": PAGE_ADDRESS}})
        command_line = [QDUO_PROGRAM, "cli", "plugin", "run", PLUGIN_FOLDER, action_name, "--text", SELECTED_TEXT, "--context", call_context, *more_words]
        cli_output = subprocess.run(command_line, env={**os.environ, "HOME": home_folder}, capture_output=True, text=True, timeout=60)
        printed_text = cli_output.stdout + cli_output.stderr
        if not os.path.exists(log_path):
            return None, printed_text
        with open(log_path, encoding="utf-8") as log_file:
            return json.load(log_file), printed_text


def value_after(given_values, option_name):
    arguments = given_values["arguments"]
    return arguments[arguments.index(option_name) + 1] if option_name in arguments else None


def run_checks():
    own_question = "这个 'tool' 值得用吗？\n$HOME 是什么"
    given_values, printed_text = run_action("ask", OPENED, "--input", own_question)
    check_that("the selection is handed over as it is", given_values and given_values["stdin"] == SELECTED_TEXT, (given_values, printed_text))
    check_that("with the question as typed and the page's address", given_values and value_after(given_values, "--prompt") == own_question and value_after(given_values, "--url") == PAGE_ADDRESS, given_values)
    check_that("and offers to go there", "已经交给 Attaché" in printed_text and "去看看" in printed_text, printed_text)

    check_that("in the default project, with its own agent", given_values and value_after(given_values, "--project") == "p2" and "--agent" not in given_values["arguments"], given_values)
    check_that("a project that cannot be asked is not offered", '"htop"' not in printed_text and "Flowy" in printed_text, printed_text)

    given_values, printed_text = run_action("ask", OPENED, "--input", "q", "--pick", "project=1", "--pick", "agent=1")
    check_that("another project and another agent go with it", given_values and value_after(given_values, "--project") == "p3" and value_after(given_values, "--agent") == "claude", (given_values, printed_text))
    given_values, printed_text = run_action("ask", OPENED, "--input", "q", "--pick", "agent=1")
    check_that("the agent a project starts anyway keeps the project's options", given_values and "--agent" not in given_values["arguments"], (given_values, printed_text))
    given_values, printed_text = run_action("ask", OPENED, "--input", "q", host_choices=None)
    check_that("an Attaché without choices is asked all the same", given_values and "--project" not in given_values["arguments"], (given_values, printed_text))

    given_values, printed_text = run_action("ask", OPENED, "--input", "")
    check_that("an empty one is written in Attaché", given_values and {"--draft", "--show"} <= set(given_values["arguments"]) and "--prompt" not in given_values["arguments"], (given_values, printed_text))

    given_values, printed_text = run_action("ask", OPENED)
    check_that("closing the panel opens nothing", given_values is None, (given_values, printed_text))

    given_values, printed_text = run_action("show", {"shown": True, "window": "@31"}, "--data", '{"window": "@31"}')
    check_that("the button goes to the window", given_values and given_values["arguments"] == ["show", "@31"], (given_values, printed_text))

    _, printed_text = run_action("ask", {"opened": False, "why": "not_running", "detail": "Attaché is not running"}, "--input", own_question)
    check_that("what went wrong is said in the person's language", "Attaché 没有在运行" in printed_text, printed_text)
    _, printed_text = run_action("ask", "", "--input", own_question)
    check_that("an Attaché from before `ask` is said to be too old", "太旧" in printed_text, printed_text)


if __name__ == "__main__":
    run_checks()
    print("all passed" if not failed_checks else f"{len(failed_checks)} failed")
    sys.exit(1 if failed_checks else 0)
