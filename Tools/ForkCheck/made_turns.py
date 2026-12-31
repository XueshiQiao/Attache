"""A made-up Claude conversation of three turns for the fork checks, as Claude
Code 2.1.358 writes one: the third turn runs a tool before it answers."""

import datetime
import json
import os
import re
import uuid

SOURCE_ID = str(uuid.UUID(int=1))
SOURCE_TITLE = "Parser rewrite"


def project_folder(home_folder, work_folder):
    return os.path.join(home_folder, ".claude/projects", re.sub(r"[^A-Za-z0-9]", "-", os.path.realpath(work_folder)))


def record_id(record_number):
    return str(uuid.UUID(int=0xF000 + record_number))


def write_turns(home_folder, work_folder):
    """Writes it and returns its path."""
    work_folder = os.path.realpath(work_folder)
    os.makedirs(project_folder(home_folder, work_folder), exist_ok=True)
    known_folder = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
    with open(os.path.join(home_folder, ".claude.json"), "w", encoding="utf-8") as config_file:
        json.dump({"hasCompletedOnboarding": True, "theme": "dark", "projects": {work_folder: known_folder}}, config_file)

    def answer_body(answer_number, content_block, stop_reason):
        return {"role": "assistant", "model": "claude-haiku-5-5", "id": f"msg_{answer_number}", "type": "message", "content": [content_block],
                "stop_reason": stop_reason, "usage": {"input_tokens": 10, "output_tokens": 5}}

    # The keys of the input are not in the alphabet's order, which a copy
    # must keep.
    tool_call = {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "true", "background": False, "about": "check"}}
    message_list = [
        ("user", {"role": "user", "content": "ask one"}),
        ("assistant", answer_body(1, {"type": "text", "text": "answer one"}, "end_turn")),
        ("user", {"role": "user", "content": "ask two"}),
        ("assistant", answer_body(2, {"type": "text", "text": "answer two"}, "end_turn")),
        ("user", {"role": "user", "content": "rewrite it with a regex"}),
        ("assistant", answer_body(3, tool_call, "tool_use")),
        ("user", {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "done"}]}),
        ("assistant", answer_body(4, {"type": "text", "text": "answer three"}, "end_turn")),
    ]
    began_at = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(minutes=5)
    record_list = []
    for record_number, (record_kind, message_body) in enumerate(message_list, 1):
        one_record = {
            "parentUuid": record_id(record_number - 1) if record_number > 1 else None, "isSidechain": False, "type": record_kind,
            "message": message_body, "uuid": record_id(record_number),
            "timestamp": (began_at + datetime.timedelta(seconds=record_number)).strftime("%Y-%m-%dT%H:%M:%S.000Z"),
            "userType": "external", "entrypoint": "cli", "cwd": work_folder, "sessionId": SOURCE_ID, "version": "2.1.358", "gitBranch": "main",
        }
        record_list.append({**one_record, "effort": "low"} if record_kind == "assistant" else one_record)
    record_list.append({"type": "ai-title", "aiTitle": SOURCE_TITLE, "sessionId": SOURCE_ID})
    source_path = os.path.join(project_folder(home_folder, work_folder), SOURCE_ID + ".jsonl")
    with open(source_path, "w", encoding="utf-8") as transcript_file:
        transcript_file.writelines(json.dumps(one_record, separators=(",", ":")) + "\n" for one_record in record_list)
    return source_path
