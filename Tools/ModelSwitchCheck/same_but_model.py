"""Exit 0 when two settings files say the same but for the model.

By what they say, not line by line: agy writes its keys in another order when
it saves, which once left a changed default model in place (2026-12-31)."""

import json
import sys


def without_model(file_path):
    with open(file_path, encoding="utf-8") as settings_file:
        settings_data = json.load(settings_file)
    settings_data.pop("model", None)
    return settings_data


try:
    sys.exit(0 if without_model(sys.argv[1]) == without_model(sys.argv[2]) else 1)
except (OSError, ValueError):
    sys.exit(1)
