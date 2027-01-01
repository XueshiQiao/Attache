#!/usr/bin/env python3
"""Hands the selection to a new agent in Attaché, with `attache-host ask`.

A QDuo process plugin: JSON-RPC 2.0 over standard input and output, one
message per line; standard error is the log. It is a process and not
JavaScript because it starts a program.

The selection goes to attache-host on standard input and every other value is
an argument of its own, with no shell in between, so quotes, `$` and line
breaks in any of them are only text.
"""
import json
import os
import queue
import shutil
import subprocess
import sys
import threading

PANEL_CLOSED = -32002
# `ask` answers once the window is there; the agent gets the message later.
HOST_SECONDS = 25
# How much of a project's command its menu shows.
COMMAND_LENGTH = 44

REASONS_ZH = {
    "not_running": "Attaché 没有在运行，先在终端里打开 attache-tui。",
    "no_project": "没有找到要用的 Attaché 项目。在 ~/.config/attache/config.toml 的 [ask] 里设置 project。",
    "two_projects": "Attaché 里有几个同名的项目，请改成不重复的名字。",
    "no_folder": "这个 Attaché 项目的文件夹不存在。",
    "not_supported": "这个 Attaché 项目启动的不是 Claude 或 Antigravity，没法把问题发给它。",
    "no_tag": "Attaché 里没有 [ask] 设置的那个标签。",
    "bad_config": "Attaché 的配置文件读不了，检查一下 ~/.config/attache/config.toml。",
    "too_long": "选中的内容太长了，最多 20 万字。",
    "empty": "没有选中文字。",
}

output_lock = threading.Lock()
reply_queues = {}       # request id -> queue for its reply
last_request = 1000


class UserClosed(Exception):
    """The panel was closed while it was asking."""


def send_message(rpc_message):
    with output_lock:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", **rpc_message}, ensure_ascii=False) + "\n")
        sys.stdout.flush()


def request_qduo(method_name, method_params):
    """Asks QDuo and waits for its reply, on this call's own thread."""
    global last_request
    reply_queue = queue.Queue()
    with output_lock:
        last_request += 1
        request_id = last_request
        reply_queues[request_id] = reply_queue
    send_message({"id": request_id, "method": method_name, "params": method_params})
    qduo_reply = reply_queue.get()
    if "error" in qduo_reply:
        if qduo_reply["error"].get("code") == PANEL_CLOSED:
            raise UserClosed
        raise RuntimeError(qduo_reply["error"].get("message", "QDuo refused"))
    return qduo_reply.get("result")


def is_chinese(call_context):
    return call_context.get("locale", "").lower().startswith("zh")


def find_host():
    """attache-tui keeps its own copy up to date here; Homebrew's is on PATH."""
    own_copy = os.path.expanduser("~/.local/bin/attache-host")
    return own_copy if os.access(own_copy, os.X_OK) else shutil.which("attache-host")


def run_host(host_arguments, selected_text, in_chinese):
    host_program = find_host()
    if not host_program:
        raise RuntimeError("没有找到 attache-host，先安装 Attaché：brew install XueshiQiao/tap/attache" if in_chinese
                           else "attache-host was not found. Install Attaché first: brew install XueshiQiao/tap/attache")
    host_output = subprocess.run([host_program, *host_arguments], input=selected_text, capture_output=True,
                                 encoding="utf-8", timeout=HOST_SECONDS)
    try:
        return json.loads(host_output.stdout)
    except ValueError:
        sys.stderr.write(host_output.stderr[:2000] + "\n")
        raise RuntimeError("这个版本的 Attaché 太旧，需要 attache-host 0.6.4 或更新的版本。" if in_chinese
                           else "This Attaché is too old: attache-host 0.6.4 or newer is needed.") from None


def read_choices():
    """The projects and agents there are to choose from, or None: an Attaché
    from before `ask choices` still takes a question, in its own project."""
    try:
        host_answer = run_host(["ask", "choices"], "", False)
    except (RuntimeError, OSError, subprocess.TimeoutExpired) as read_error:
        sys.stderr.write(f"no choices: {read_error}\n")
        return None
    return host_answer if host_answer.get("choices") else None


def short_command(whole_command):
    return whole_command if len(whole_command) <= COMMAND_LENGTH else whole_command[:COMMAND_LENGTH - 1] + "…"


def make_menus(host_choices, in_chinese):
    """Two menus: the project, and who answers. A project that starts neither
    Claude nor Antigravity is left out, so that no choice fails after the
    question has been typed. With no default project, the first one stands."""
    usable_projects = [one_project for one_project in host_choices["projects"] if one_project.get("agent")]
    if not usable_projects:
        return []
    project_ids = [one_project["id"] for one_project in usable_projects]
    default_id = host_choices.get("default_project")
    return [
        {"id": "project", "title": "项目" if in_chinese else "Project",
         "selected": project_ids.index(default_id) if default_id in project_ids else 0,
         "items": [{"title": one_project["name"], "subtitle": short_command(one_project["command"]), "value": one_project["id"]}
                   for one_project in usable_projects]},
        {"id": "agent", "title": "Agent", "selected": 0,
         "items": [{"title": "按项目设置" if in_chinese else "The project's own", "value": ""}]
                  + [{"title": one_agent["label"], "value": one_agent["command"]} for one_agent in host_choices["agents"]]},
    ]


def chosen_arguments(host_choices, menu_values):
    """`--project` and `--agent` for what was picked. An agent the project
    starts anyway is left to the project, whose command has its options: a
    plain `claude` in its place would drop what it may do without asking."""
    project_id, agent_command = menu_values.get("project"), menu_values.get("agent")
    if not project_id:
        return []
    own_agent = next((one_project["agent"] for one_project in host_choices["projects"] if one_project["id"] == project_id), None)
    return ["--project", project_id] + (["--agent", agent_command] if agent_command and agent_command != own_agent else [])


def open_question(call_id, call_context, question_text, place_arguments):
    """A new window in Attaché. No question: the selection waits in the draft
    there, for the question to be typed after it."""
    in_chinese = is_chinese(call_context)
    host_arguments = ["ask", "--json", "--text", "-", *place_arguments]
    host_arguments += ["--prompt", question_text] if question_text else ["--draft", "--show"]
    page_address = (call_context.get("browser") or {}).get("url") or ""
    if page_address.startswith(("https://", "http://")):
        host_arguments += ["--url", page_address]
    host_answer = run_host(host_arguments, call_context.get("text", ""), in_chinese)
    if not host_answer.get("opened"):
        detail_text = host_answer.get("detail") or host_answer.get("why") or "?"
        raise RuntimeError(REASONS_ZH.get(host_answer.get("why"), detail_text) if in_chinese else detail_text)
    if not question_text:
        return None
    window_name = host_answer.get("name", "")
    send_message({"method": "ui.set", "params": {"call": call_id, "markdown": (
        f"已经交给 Attaché 了，新窗口在「{window_name}」里。" if in_chinese else f"Attaché has it, in a new window in “{window_name}”.")}})
    send_message({"method": "ui.addButton", "params": {"call": call_id, "title": "去看看" if in_chinese else "Show",
                                                       "action": "show", "data": {"window": host_answer["window"]}}})
    return {"type": "keep"}


def run_ask(call_id, call_context, _button_data):
    in_chinese = is_chinese(call_context)
    host_choices = read_choices()
    input_params = {"call": call_id, "multiline": True,
                    "title": "想问什么？留空就带着选中的内容去 Attaché 里写" if in_chinese else "What do you want to ask? Leave it empty to write it in Attaché"}
    if host_choices:
        input_params["menus"] = make_menus(host_choices, in_chinese)
    try:
        typed_answer = request_qduo("ui.input", input_params)
    except UserClosed:
        return None
    place_arguments = []
    if isinstance(typed_answer, dict):  # a QDuo that knows no menus gives the text alone
        place_arguments = chosen_arguments(host_choices, typed_answer["menus"])
        typed_answer = typed_answer["text"]
    return open_question(call_id, call_context, (typed_answer or "").strip(), place_arguments)


def run_show(_call_id, call_context, button_data):
    host_answer = run_host(["show", (button_data or {}).get("window", "")], "", is_chinese(call_context))
    if not host_answer.get("shown"):
        raise RuntimeError("没能跳过去：那个窗口已经关了，或者 attache-tui 没有在运行。" if is_chinese(call_context)
                           else f"It could not be shown: {host_answer.get('why')}")
    return None


ACTION_RUNNERS = {"ask": run_ask, "show": run_show}


def handle_call(rpc_request):
    call_params = rpc_request["params"]
    try:
        action_runner = ACTION_RUNNERS[call_params["action"]]
        call_result = action_runner(call_params["call"], call_params.get("context") or {}, call_params.get("data"))
        send_message({"id": rpc_request["id"], "result": call_result})
    except Exception as call_error:  # shown to the person in the panel
        send_message({"id": rpc_request["id"], "error": {"code": -32000, "message": str(call_error) or type(call_error).__name__}})


def main():
    for input_line in sys.stdin:  # ends when QDuo closes the pipe; then exit
        if not input_line.strip():
            continue
        rpc_message = json.loads(input_line)
        method_name = rpc_message.get("method")
        if method_name is None:  # a reply to one of our requests
            reply_queue = reply_queues.pop(rpc_message.get("id"), None)
            if reply_queue:
                reply_queue.put(rpc_message)
        elif method_name == "initialize":
            send_message({"id": rpc_message["id"], "result": {"apiVersion": 1, "exports": {"actions": list(ACTION_RUNNERS), "translators": []}}})
        elif method_name == "action.run":
            threading.Thread(target=handle_call, args=(rpc_message,), daemon=True).start()
        elif method_name == "shutdown":
            send_message({"id": rpc_message["id"], "result": {}})
            break
        elif "id" in rpc_message:
            send_message({"id": rpc_message["id"], "error": {"code": -32601, "message": "method not found: " + method_name}})
        # call.cancel: nothing to stop. The window is opened in a moment, and
        # one already open is the person's.


if __name__ == "__main__":
    main()
