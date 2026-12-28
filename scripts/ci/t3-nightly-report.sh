#!/usr/bin/env bash
# What a daily run of scripts/ci/t3-nightly.sh found, as one issue in this project.
#
#   t3-nightly-report.sh <0 passed, else failed> <T3 version> <log of the test>
#
# The first failure opens an issue labelled `t3-nightly` and a task merge request
# for it: agency's developer starts on a merge request with kit::task and
# status::ready, never on an issue. Later failures add a note per version. A run
# that passes closes the issue; the merge request stays with whoever has it.
set -euo pipefail
result=$1 version=$2 log=$3
: "${CI_API_V4_URL:?}" "${CI_PROJECT_ID:?}" "${CI_PROJECT_URL:?}" "${GITLAB_TOKEN:?}" "${CI_DEFAULT_BRANCH:?}"
api() {
  local method=$1 route=$2
  shift 2
  curl -fsS --retry 3 -X "$method" --header @<(printf 'PRIVATE-TOKEN: %s' "$GITLAB_TOKEN") \
    --header "Content-Type: application/json" "$CI_API_V4_URL/projects/$CI_PROJECT_ID$route" "$@"
}
issue=$(api GET "/issues?state=opened&labels=t3-nightly&per_page=1" | jq -r '.[0].iid // empty')

if [ "$result" -eq 0 ]; then
  [ -n "$issue" ] || exit 0
  api POST "/issues/$issue/notes" --data "$(jq -n --arg v "$version" '{body: "The session view works with T3 \($v)."}')" >/dev/null
  api PUT "/issues/$issue" --data '{"state_event":"close"}' >/dev/null
  echo "closed #$issue"
  exit 0
fi

# Only the names of the checks: the rest of the log has paths of the runner.
failed=$(grep '^FAIL ' "$log" | cut -c1-200 | tr -d '`' || true)
# shellcheck disable=SC2016 # Markdown, no command.
found=$(printf 'T3 %s fails:\n\n```\n%s\n```\n\nJob: %s' "$version" "${failed:-the test did not finish}" "${CI_JOB_URL:-}")
if [ -n "$issue" ]; then
  if ! api GET "/issues/$issue/notes?per_page=100" | jq -e --arg v "$version" 'any(.[]; .body | contains("T3 \($v) fails"))' >/dev/null &&
    ! api GET "/issues/$issue" | jq -e --arg v "$version" '.description | contains("T3 \($v) fails")' >/dev/null; then
    api POST "/issues/$issue/notes" --data "$(jq -n --arg b "$found" '{body: $b}')" >/dev/null
  fi
  echo "still open: $CI_PROJECT_URL/-/issues/$issue"
  exit 0
fi

title="The T3 session view does not work with T3 $version"
issue=$(api POST /issues --data "$(jq -n --arg t "$title" --arg d "$found" '{title: $t, description: $d, labels: "t3-nightly"}')" | jq -r .iid)
slug=t3-nightly-$(tr -c 'a-z0-9\n' - <<<"$version")
plan=$(
  cat <<PLAN
---
title: "$title"
status: "status::ready"
kind: task
---
The daily check runs the session view of \`layers/t3-env\` against the newest T3 nightly. It fails with T3 $version. See #$issue for the failed checks.

## Goal

\`layers/t3-env/view\` works with T3 $version and still with the nightly before it. Desktops ask for both.

## Steps

1. Run \`T3_NIGHTLY_VERSION=$version bash scripts/ci/t3-nightly.sh\` and read which check fails.
2. Find what T3 changed: the calls are in \`view/service.mjs\` and \`view/wire.mjs\`, the prompt texts in \`view/adapter.mjs\`. T3's source is github.com/pingdotgg/t3code.
3. Change the layer. T3 itself stays as released: no patch, no fork. Rig's core learns nothing about T3.
4. When T3 can no longer do what a check asks for, say so on this merge request and ask. Do not weaken the check.

Design: \`docs/superpowers/specs/2026-12-27-t3-session-view-design.md\`.

## Acceptance

- \`bash scripts/ci/t3-nightly.sh\` passes for T3 $version and for the version before it (\`T3_NIGHTLY_VERSION\`).
PLAN
)
api POST /repository/commits --data "$(jq -n --arg b "$slug" --arg s "$CI_DEFAULT_BRANCH" --arg m "Plan: $title" --arg p ".slopkit/plans/tasks/$slug/plan.md" --arg c "$plan" \
  '{branch: $b, start_branch: $s, commit_message: $m, actions: [{action: "create", file_path: $p, content: $c}]}')" >/dev/null
api POST /merge_requests --data "$(jq -n --arg b "$slug" --arg s "$CI_DEFAULT_BRANCH" --arg t "$title" --arg d "$(printf '%s\n\nCloses #%s' "$found" "$issue")" \
  '{source_branch: $b, target_branch: $s, title: $t, description: $d, labels: "kit::task,status::ready", remove_source_branch: true}')" |
  jq -r '"opened " + .web_url'
