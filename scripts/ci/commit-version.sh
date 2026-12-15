#!/usr/bin/env bash
# Commit the version bump (VERSION, package.json, client/package.json) to the
# default branch and push it, retrying when another push wins the race.
#
# Reads: CI_PUSH_TOKEN or GITLAB_TOKEN, CI_DEFAULT_BRANCH, CI_COMMIT_SHA,
# CI_SERVER_HOST, CI_PROJECT_PATH, RIG_RELEASE_VERSION.
set -euo pipefail

token="${CI_PUSH_TOKEN:-${GITLAB_TOKEN:-}}"
if [ -z "$token" ]; then
  echo "ERROR: set CI_PUSH_TOKEN (or GITLAB_TOKEN) to push version bumps"
  exit 1
fi
git checkout -B "$CI_DEFAULT_BRANCH" "$CI_COMMIT_SHA"
git add VERSION package.json client/package.json
if git diff --cached --quiet; then
  echo "version files already committed"
  exit 0
fi
git config user.email "ci@${CI_SERVER_HOST}"
git config user.name "rig-ci"
git commit -m "chore(release): ${RIG_RELEASE_VERSION} [skip ci]"
remote="https://gitlab-ci-token:${token}@${CI_SERVER_HOST}/${CI_PROJECT_PATH}.git"
# The auto-documenter can push a docs commit while this job runs, and two
# pipelines can finish together. Rebase onto the current branch tip and retry
# the push: a rejected push loses the bump and reds main for a race the job
# can win.
push_bump() {
  git fetch "$remote" "$CI_DEFAULT_BRANCH"
  git rebase FETCH_HEAD
  git push "$remote" "HEAD:${CI_DEFAULT_BRANCH}"
}
for attempt in 1 2 3; do
  if push_bump; then
    exit 0
  fi
  echo "commit-version: push attempt ${attempt} lost a race; retrying" >&2
  sleep $((attempt * 5))
done
echo "ERROR: commit-version could not push the version bump after 3 attempts" >&2
exit 1
