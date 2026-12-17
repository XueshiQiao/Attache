#!/bin/sh
# Pull LiteLLM's model price table — the one ccusage and CCSwitcher price
# Claude Code transcripts with — keep the Claude rows and the fields a turn's
# cost needs, and write prices/claude.json, which is compiled into
# attache-host. Run it by hand before a release; the result is committed, so
# attache-host never needs the network (or GitHub) to price a turn.
set -eu
cd "$(dirname "$0")"
URL="https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json"
TMP=$(mktemp)
trap 'rm -f "$TMP"' EXIT
/usr/bin/curl -fsSL --max-time 60 "$URL" -o "$TMP"
FETCHED_AT=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
/usr/bin/python3 - "$TMP" claude.json "$FETCHED_AT" <<'PY'
import json, sys
src, dest, fetched_at = sys.argv[1:4]
data = json.load(open(src))
keep = ["input_cost_per_token", "output_cost_per_token", "cache_creation_input_token_cost",
        "cache_creation_input_token_cost_above_1hr", "cache_read_input_token_cost",
        "input_cost_per_token_above_200k_tokens", "output_cost_per_token_above_200k_tokens",
        "cache_creation_input_token_cost_above_200k_tokens", "cache_read_input_token_cost_above_200k_tokens"]
models = {}
for name, e in data.items():
    # Claude Code writes bare ids; the provider-prefixed rows are other routes.
    if not name.startswith("claude-") or not isinstance(e, dict):
        continue
    row = {k: e[k] for k in keep if isinstance(e.get(k), (int, float))}
    fast = (e.get("provider_specific_entry") or {}).get("fast")
    if isinstance(fast, (int, float)):
        row["fast"] = fast
    if row.get("input_cost_per_token") or row.get("output_cost_per_token"):
        models[name] = row
if len(models) < 10:
    sys.exit(f"only {len(models)} Claude rows: not the price table")
out = {"_meta": {"source": "https://github.com/BerriAI/litellm (model_prices_and_context_window.json)",
                 "fetched_at": fetched_at, "models": len(models)},
       "models": dict(sorted(models.items()))}
with open(dest, "w") as f:
    json.dump(out, f, indent=1, sort_keys=False)
    f.write("\n")
print(f"{len(models)} Claude models -> {dest}")
PY
