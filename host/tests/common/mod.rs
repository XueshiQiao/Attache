//! What more than one of these tests runs in place of a real agent.

/// Claude as far as attache-host can see. What a message says decides what
/// its turn does: `slow` takes three seconds, `ask` stops at a permission.
pub const FAKE: &str = r#"
S="s-$$"; R=$(printf '─%.0s' {1..60})
mkdir -p "$HOME/.claude/sessions" "$HOME/.claude/projects/$(pwd -P | sed 's/[^A-Za-z0-9]/-/g')"
T="$HOME/.claude/projects/$(pwd -P | sed 's/[^A-Za-z0-9]/-/g')/$S.jsonl"
say() { printf '{"pid":%s,"sessionId":"%s","cwd":"%s","status":"%s","statusUpdatedAt":%s000}' "$$" "$S" "$(pwd -P)" "$1" "$(date +%s)" > "$HOME/.claude/sessions/$$.json"; }
now() { date -u +%Y-%m-%dT%H:%M:%S.000Z; }
box() { printf '\e[H\e[2J%b%s\n❯ %s\n%s\n  ? for shortcuts\n' "$1" "$R" "$typed" "$R"; }
trap 'rm -f "$HOME/.claude/sessions/$$.json"; exit 0' HUP TERM
stty -echo -icanon -icrnl
printf '\e[?2004h'
typed=""; paste=0; esc=""
sleep 0.5
if [ "$1" = trust ]; then
  say waiting
  printf '%s\n Do you trust the files in this folder?\n\n   %s\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n' "$R" "$PWD"
  while IFS= read -rsn1 k; do [ "$k" = 1 ] && break; done
fi
say idle; box '⏺ Ready.\n\n'
turn() {
  local text=$1 flat=${1//$'\r'/ / }
  flat=${flat//$'\n'/ / }
  typed=""
  printf '{"type":"user","uuid":"u%s","timestamp":"%s","message":{"role":"user","content":"%s"}}\n' "$RANDOM" "$(now)" "$flat" >> "$T"
  say busy; box '✻ Honking… (2s · ↓ 1.3k tokens)\n\n'
  case $text in
  *slow*) sleep 3 ;;
  *ask*)
    say waiting
    printf '\e[H\e[2J%s\n Bash command\n\n   make release\n   Build it\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n' "$R"
    while IFS= read -rsn1 k; do [ "$k" = 1 ] && break; done
    say busy; box '✻ Honking… (9s · ↓ 1.3k tokens)\n\n'; sleep 1 ;;
  *) sleep 1 ;;
  esac
  printf '{"type":"assistant","uuid":"a%s","timestamp":"%s","message":{"role":"assistant","model":"claude-x","content":[{"type":"text","text":"Answer to [%s]"}]}}\n' "$RANDOM" "$(now)" "$flat" >> "$T"
  say idle; box '⏺ Done.\n\n'
}
while IFS= read -rsn1 -d '' k; do
  if [ -n "$esc" ] || [ "$k" = $'\e' ]; then
    esc="$esc$k"
    case $esc in
    *'[200~') paste=1; esc="" ;;
    *'[201~') paste=0; esc=""; box '⏺ Ready.\n\n' ;;
    esac
    continue
  fi
  if [ $paste = 0 ] && { [ "$k" = $'\r' ] || [ "$k" = $'\n' ]; }; then turn "$typed"; continue; fi
  typed="$typed$k"
  [ $paste = 0 ] && box '⏺ Ready.\n\n'
done
"#;
