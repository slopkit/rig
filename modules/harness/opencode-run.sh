#!/usr/bin/env bash
# OpenCode one-shot harness helper, materialized by the opencode harness module
# at `harness/opencode/run.sh` and named as argv by `harness.json`
# `{"mode":"run","run":["bash","./harness/opencode/run.sh"]}`.
#
# Contract from the harness runner (runtime/src/harness-runner.ts):
#   run.sh --id <conversation> --message <prompt> [--data <json>]
#
#   --message  the rendered prompt, passed to OpenCode as its positional message
#   --data     the trigger/webhook payload; OpenCode has no equivalent, so it is
#              accepted and dropped
#   --id       rig conversation id (Slack thread / CI conversation / session id)
#
# The helper prints nothing of its own: OpenCode's stdout and stderr pass
# straight through and its exit status is returned, so `end_turn`/`error` and
# the Process tab still reflect the run.
#
# Auto-approve: the pinned CLI (opencode 1.18.25, probed with `run --help`) has
# `--auto` — "auto-approve permissions that are not explicitly denied" — and it
# is passed. `slack-agent` already writes an explicit permission block via
# `disableNativeTools` (`"*" = "deny"`, layer tools `"allow"`), so `--auto`
# changes nothing there; it only saves agents that leave a permission unset from
# stalling a trigger run on a permission prompt.
#
# Session continuity (spec mechanism 2). Mechanism 1 is out: `opencode run
# --session <unknown id>` is rejected with `Session not found` (exit 1), so a rig
# conversation id cannot be used as an OpenCode session id. Instead the created
# session id is learned from OpenCode's own session store — `opencode session
# list --format json`, which lists newest first and is scoped to the run's project
# (the session workdir, which is also this helper's cwd) — by comparing the newest
# session before and after a fresh run (harness runs are serialized per session,
# so the new entry is this run's), and the conversation → session id mapping is
# kept in the session home at:
#
#   $XDG_STATE_HOME/opencode-run/<conversationId>   (one id per line)
#
# The home is the persisted per-session copy, and `XDG_STATE_HOME` is already set
# by bwrapEnterArgs (`/home/agent/.local/state`). The mapping is written
# atomically (temp name + `mv`) and only inside the home; OpenCode's session store
# is read, never written by us. A stored id that is no longer in the store is
# dropped before the run, so a stale mapping costs continuity, never a failed
# mention. `--id` absent (or unusable as a file name) means no mapping is
# recorded.

set -uo pipefail

conversation_id=""
message=""

while [ $# -gt 0 ]; do
  case "$1" in
    --id)
      conversation_id="${2:-}"
      shift 2
      ;;
    --message)
      message="${2:-}"
      shift 2
      ;;
    --data)
      shift 2
      ;;
    *)
      echo "opencode-run: unexpected argument: $1" >&2
      exit 2
      ;;
  esac
done

if [ -z "$message" ]; then
  echo "opencode-run: --message is required" >&2
  exit 2
fi

# A conversation id is used as a file name. Anything else (a path, whitespace)
# cannot key the mapping, so that run simply gets no continuity.
case "$conversation_id" in
  "" | *[!A-Za-z0-9._-]* ) conversation_id="" ;;
esac

state_dir="${XDG_STATE_HOME:-$HOME/.local/state}/opencode-run"
map_file=""
if [ -n "$conversation_id" ]; then
  map_file="$state_dir/$conversation_id"
fi

# Session ids as OpenCode prints them in its store listing.
session_ids() {
  opencode session list --format json 2>/dev/null | grep -o 'ses_[A-Za-z0-9_-]*'
}

# Newest session in the store, or empty when OpenCode never ran in this home.
newest_session_id() {
  session_ids | head -n 1
}

session_in_store() {
  [ -n "$1" ] || return 1
  session_ids | grep -qx -- "$1"
}

record_session_id() {
  [ -n "$map_file" ] || return 0
  [ -n "$1" ] || return 0
  mkdir -p "$state_dir" || return 0
  tmp="$map_file.tmp.$$"
  printf '%s\n' "$1" > "$tmp" || return 0
  mv -f "$tmp" "$map_file" || rm -f "$tmp"
}

stored_id=""
if [ -n "$map_file" ] && [ -f "$map_file" ]; then
  stored_id="$(tail -n 1 "$map_file" | tr -d '[:space:]')"
fi
if [ -n "$stored_id" ] && ! session_in_store "$stored_id"; then
  stored_id=""
fi

# `--` so a prompt that starts with `-` is still read as the message.
if [ -n "$stored_id" ]; then
  opencode run --auto --session "$stored_id" -- "$message"
  exit $?
fi

newest_before="$(newest_session_id)"
opencode run --auto -- "$message"
code=$?

if [ -n "$map_file" ]; then
  newest_after="$(newest_session_id)"
  if [ -n "$newest_after" ] && [ "$newest_after" != "$newest_before" ]; then
    record_session_id "$newest_after"
  fi
fi

exit "$code"
