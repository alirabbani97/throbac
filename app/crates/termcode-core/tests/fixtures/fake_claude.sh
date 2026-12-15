#!/bin/sh
# Fake `claude` for machine-mode tests: no network, no real Claude. Logs its args and every line
# throbac writes to stderr, and replays a recorded session (FAKE_CLAUDE_REPLAY, default the
# haiku_deny_read fixture) on stdout: the initialize answer (with our request id), then after the
# first prompt the rest, pausing at each permission request until throbac replies.
# FAKE_CLAUDE_DELAY: seconds between lines (default 0). FAKE_CLAUDE_AUTO=1: replay without
# waiting for a prompt or for permission replies (to see a conversation before input exists).
# throbac's own control requests (get_settings, set_model, ...) are answered with success
# whenever the fake reads; FAKE_CLAUDE_REFUSE=<subtype> answers that one with an error.
replay=${FAKE_CLAUDE_REPLAY:-$(dirname "$0")/haiku_deny_read.jsonl}
delay=${FAKE_CLAUDE_DELAY:-0}
echo "args: $*" >&2
echo "cwd: $(pwd)" >&2
echo "checkpointing: ${CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING:-unset}" >&2
IFS= read -r init || exit 1
echo "sent: $init" >&2
id=$(printf '%s' "$init" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
# Inside the loop stdin is the replay file; throbac's lines come in on fd 3.
exec 3<&0
model=claude-haiku-5-5
effort=medium
# Like the real one: replayed lines carry the id it was started with (--session-id / --resume),
# and /clear moves it to a new id (a new system/init).
sid=
prev=
for a in "$@"; do
  case $prev in --session-id|--resume) sid=$a ;; esac
  prev=$a
done
out() {
  if [ -n "$sid" ]; then printf '%s\n' "$1" | sed "s/\"session_id\":\"[^\"]*\"/\"session_id\":\"$sid\"/g"; else printf '%s\n' "$1"; fi
}
clear_session() {
  sid=$(cat /proc/sys/kernel/random/uuid)
  printf '{"type":"system","subtype":"init","cwd":"%s","session_id":"%s","model":"%s","permissionMode":"default","slash_commands":[]}\n' "$(pwd)" "$sid" "$model"
  printf '{"type":"result","subtype":"success","is_error":false,"result":"","session_id":"%s"}\n' "$sid"
}
# Answers one of throbac's control requests.
answer() {
  rid=$(printf '%s' "$1" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  sub=$(printf '%s' "$1" | sed -n 's/.*"subtype":"\([^"]*\)".*/\1/p')
  if [ -n "$FAKE_CLAUDE_REFUSE" ] && [ "$sub" = "$FAKE_CLAUDE_REFUSE" ]; then
    printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"refused by the fake"}}\n' "$rid"
    return
  fi
  body='{}'
  case $sub in
    set_model) model=$(printf '%s' "$1" | sed -n 's/.*"model":"\([^"]*\)".*/\1/p'); model=${model:-claude-opus-5-5} ;;
    apply_flag_settings) effort=$(printf '%s' "$1" | sed -n 's/.*"effortLevel":"\([^"]*\)".*/\1/p') ;;
    get_settings) body="{\"applied\":{\"model\":\"$model\",\"effort\":\"$effort\"}}" ;;
    get_context_usage) body='{"totalTokens":48200,"maxTokens":200000,"percentage":24.1}' ;;
    rewind_files) case $1 in
        *'"dry_run":true'*) body='{"canRewind":true,"filesChanged":["/w/a.txt"],"insertions":2,"deletions":1}' ;;
        *) body='{"canRewind":true,"skippedLinks":0}' ;;
      esac ;;
    get_usage) body='{"session":{"total_cost_usd":1.84,"total_lines_added":12,"total_lines_removed":3},"subscription_type":"max","rate_limits":{"five_hour":{"utilization":64,"resets_at":"2026-01-05T14:00:00+00:00"}}}' ;;
  esac
  printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":%s}}\n' "$rid" "$body"
}
# throbac's next line that isn't a control request (those are answered on the way) into $got.
next() {
  while IFS= read -r got <&3; do
    echo "sent: $got" >&2
    case $got in
      *'"type":"control_request"'*) answer "$got" ;;
      *'"text":"/clear"'[,}]*) clear_session; return 0 ;;
      *) return 0 ;;
    esac
  done
  return 1
}
n=0
while IFS= read -r line; do
  n=$((n + 1))
  if [ $n -eq 1 ]; then
    out "$(printf '%s' "$line" | sed "s/req_init_1/$id/")"
    if [ -z "$FAKE_CLAUDE_AUTO" ]; then
      next || exit 1
    fi
    continue
  fi
  out "$line"
  if [ -z "$FAKE_CLAUDE_AUTO" ]; then
    case $line in
      *'"subtype":"can_use_tool"'*) next ;;
    esac
  fi
  [ "$delay" = 0 ] || sleep "$delay"
done < "$replay"
# Like claude -p with stream-json input: wait for more input until stdin closes.
while next; do :; done
