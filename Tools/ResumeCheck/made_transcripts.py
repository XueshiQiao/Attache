"""Made-up Claude conversations for the resume checks: write_transcripts().

Each is a transcript as Claude Code 2.1.358 writes one, under
<home>/.claude/projects, with an id that ends in its number here."""

import datetime
import json
import os
import re
import uuid


def saved_id(conversation_number):
    return str(uuid.UUID(int=conversation_number))


def as_command(command_name, command_args=""):
    return (
        f"<command-name>/{command_name}</command-name>\n            <command-message>{command_name}</command-message>\n"
        f"            <command-args>{command_args}</command-args>"
    )


def write_transcripts(home_folder, work_folder):
    work_folder = os.path.realpath(work_folder)
    project_folder = os.path.join(home_folder, ".claude/projects", re.sub(r"[^A-Za-z0-9]", "-", work_folder))
    os.makedirs(project_folder, exist_ok=True)
    # Past the first-run screens and the trust question, for the real Claude.
    known_folder = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
    with open(os.path.join(home_folder, ".claude.json"), "w", encoding="utf-8") as config_file:
        json.dump({"hasCompletedOnboarding": True, "theme": "dark", "projects": {work_folder: known_folder}}, config_file)

    def add_conversation(conversation_number, minutes_ago, first_said, reply_text="ok", entry_point="cli", branch_name="main", later_records=()):
        session_id, parent_id, record_list = saved_id(conversation_number), None, []
        began_at = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(minutes=minutes_ago)
        for turn_index, (role_name, said_text) in enumerate((("user", first_said), ("assistant", reply_text))):
            message_body = {"role": role_name, "content": said_text}
            if role_name == "assistant":
                message_body = {
                    "role": role_name, "model": "claude-haiku-5-5", "id": f"msg_{conversation_number}", "type": "message",
                    "content": [{"type": "text", "text": said_text}], "usage": {"input_tokens": 10, "output_tokens": 5},
                }
            own_id = str(uuid.uuid4())
            record_list.append({
                "parentUuid": parent_id, "isSidechain": False, "type": role_name, "message": message_body, "uuid": own_id,
                "timestamp": (began_at + datetime.timedelta(seconds=turn_index)).strftime("%Y-%m-%dT%H:%M:%S.000Z"),
                "userType": "external", "entrypoint": entry_point, "cwd": work_folder, "sessionId": session_id,
                "version": "2.1.358", "gitBranch": branch_name,
            })
            parent_id = own_id
        record_list += [dict(later_record, sessionId=session_id) for later_record in later_records]
        file_path = os.path.join(project_folder, session_id + ".jsonl")
        with open(file_path, "w", encoding="utf-8") as transcript_file:
            # No spaces after the colons, as Claude writes them.
            transcript_file.writelines(json.dumps(one_record, ensure_ascii=False, separators=(",", ":")) + "\n" for one_record in record_list)
        os.utime(file_path, (began_at.timestamp(), began_at.timestamp()))

    ai_title = {"type": "ai-title", "aiTitle": "Tidy the build script"}
    add_conversation(1, 5, "Tidy the build script", "Done: the two loops are one.", later_records=[ai_title])
    add_conversation(2, 180, "看看列表怎么写", "好的，写好了。", branch_name="feature/x")
    own_name = [{"type": "ai-title", "aiTitle": "Named by Claude"}, {"type": "custom-title", "customTitle": "我起的名字"}]
    add_conversation(3, 1800, "first words", "The name is yours.", later_records=own_name)
    add_conversation(4, 50, "from a script", entry_point="sdk-cli")
    add_conversation(5, 60, as_command("loop", "5m check it"))
    add_conversation(6, 70, as_command("review", "the parser"), "Reviewed.")
    add_conversation(9, 200, "搜索一下日志", "找到了。", branch_name="feature/y")
    add_conversation(8, 4000, "a long one, left for long", "Read all of it.")
    add_conversation(7, 80, "older words", later_records=[{"type": "last-prompt", "lastPrompt": "the newest words"}])
