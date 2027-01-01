#!/usr/bin/env bash
#
# Guard the deploy gate's tag plumbing without a cluster.
#
# The gate decides whether the runtime image changed, but the decision only
# reaches the deploy when the tag it computes reaches the Push component
# (`GIT_COMMIT`, read by `ci/deploy.sh`). A child process cannot export into the
# `deploy` job's shell, so the tag travels through `deploy-image.env`. When that
# link broke, every push deployed, the live image carried the commit SHA instead
# of `img-<fingerprint>`, the skip check below never matched, and each pipeline
# restarted the runtime. This test fails if the link breaks again.
#
# No cluster and no network: a stub `kubectl` prints whatever image the test
# wants to be live.
set -euo pipefail

# On main the job has the app's real key and the pipeline's own source.
unset CI_PIPELINE_SOURCE KUBECONFIG PUSH_DEPLOY_KUBECONFIG_SLOPKIT_RIG

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fail() {
  echo "deploy-gate test: $*" >&2
  exit 1
}

# The gate resolves Dockerfile/deploy.nix and writes deploy-image.env next to
# itself, so give it its own root instead of scribbling in the checkout.
root="$tmp/repo"
mkdir -p "$root/scripts/ci" "$root/dist" "$tmp/bin"
cp "$repo/scripts/deploy-gate.sh" "$root/scripts/"
cp "$repo/scripts/ci/deploy-gate-env.sh" "$root/scripts/ci/"
cp "$repo/Dockerfile" "$repo/deploy.nix" "$root/"
printf 'test runtime artifact\n' >"$root/dist/rig-runtime-linux-x64.gz"

cat >"$tmp/bin/kubectl" <<'EOF'
#!/usr/bin/env bash
printf '%s' "${FAKE_LIVE_IMAGE:?}"
EOF
chmod +x "$tmp/bin/kubectl"

run_gate() {
  rm -f "$root/deploy-image.env"
  env ${3:+"CI_PIPELINE_SOURCE=$3"} PATH="$tmp/bin:$PATH" FAKE_LIVE_IMAGE="$1" \
    RIG_IMAGE_ARTIFACT="${2:-$root/dist/rig-runtime-linux-x64.gz}" \
    bash "$root/scripts/deploy-gate.sh" >/dev/null
  # shellcheck disable=SC1091
  . "$root/deploy-image.env"
}

image="registry.example:5000/slopkit-rig/relay"
# What Push deploys: tag and digest.
digest="@sha256:$(printf 'a%.0s' {1..64})"
fingerprint="$(PATH="$tmp/bin:$PATH" FAKE_LIVE_IMAGE="$image:commit-sha" bash "$root/scripts/deploy-gate.sh" |
  sed -n 's/^deploy-gate: runtime image tag //p')"
[ -n "$fingerprint" ] || fail "the gate printed no image tag"
case "$fingerprint" in
  img-*) ;;
  *) fail "image tag $fingerprint is not content-addressed" ;;
esac

# 1. A live deployment on a commit tag: deploy, and hand the tag to the deployer.
run_gate "$image:commit-sha"
[ "${RIG_DEPLOY_SKIPPED:-}" = 0 ] || fail "expected a rollout, got RIG_DEPLOY_SKIPPED=$RIG_DEPLOY_SKIPPED"
[ "${GIT_COMMIT:-}" = "$fingerprint" ] ||
  fail "GIT_COMMIT=${GIT_COMMIT:-<unset>} does not reach the deployer (want $fingerprint)"
[ "${RIG_RUNTIME_IMAGE_TAG:-}" = "$fingerprint" ] || fail "RIG_RUNTIME_IMAGE_TAG is not the fingerprint"

# 2. The tag survives a child process, which is how `ci/deploy.sh` reads it.
cat >"$tmp/deploy-child.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
# What the deploy job does: `set -a; . ./deploy-image.env; set +a`.
set -a
. "$1"
set +a
# A grandchild stands in for the Push component's `ci/deploy.sh`.
bash -c 'printf %s "${GIT_COMMIT:-}"'
EOF
child="$(bash "$tmp/deploy-child.sh" "$root/deploy-image.env")"
[ "$child" = "$fingerprint" ] || fail "a child process sees GIT_COMMIT=$child"

# 3. The same bytes are already live: no rollout, same tag.
for live in "$image:$fingerprint$digest" "$image:$fingerprint"; do
  run_gate "$live"
  [ "${RIG_DEPLOY_SKIPPED:-}" = 1 ] || fail "$live: expected a skip, got RIG_DEPLOY_SKIPPED=$RIG_DEPLOY_SKIPPED"
  [ "${GIT_COMMIT:-}" = "$fingerprint" ] || fail "a skip must keep the same tag, got ${GIT_COMMIT:-<unset>}"
done
for live in "$image:img-other$digest" "$image$digest"; do
  run_gate "$live"
  [ "${RIG_DEPLOY_SKIPPED:-}" = 0 ] || fail "$live is another image and must be replaced"
done

# A pipeline started by hand deploys anyway.
run_gate "$image:$fingerprint$digest" "" web
[ "${RIG_DEPLOY_SKIPPED:-}" = 0 ] || fail "a pipeline started by hand must deploy"

# A skip ends the deploy job before the Push component builds the image again.
job() {
  (cd "$root" && env PATH="$tmp/bin:$PATH" FAKE_LIVE_IMAGE="$1" \
    bash -euc '. scripts/ci/deploy-gate-env.sh; echo "Push deploys $GIT_COMMIT"') | grep '^Push deploys' || true
}
[ -z "$(job "$image:$fingerprint$digest")" ] || fail "a skipped deploy still ran"
[ "$(job "$image:commit-sha$digest")" = "Push deploys $fingerprint" ] || fail "a needed deploy did not run"

# 4. A changed artifact is a different tag, so it deploys.
cp "$root/dist/rig-runtime-linux-x64.gz" "$tmp/other.gz"
printf 'different bytes\n' >>"$tmp/other.gz"
run_gate "$image:$fingerprint" "$tmp/other.gz"
[ "${RIG_DEPLOY_SKIPPED:-}" = 0 ] || fail "changed bytes must deploy"
[ "${GIT_COMMIT:-}" != "$fingerprint" ] || fail "changed bytes kept the old tag"

# 5. No artifact (a job that did not build one): leave the tag commit-based.
rm -f "$root/deploy-image.env"
PATH="$tmp/bin:$PATH" FAKE_LIVE_IMAGE="$image:commit-sha" \
  RIG_IMAGE_ARTIFACT="$tmp/missing.gz" bash "$root/scripts/deploy-gate.sh" >/dev/null
grep -q '^GIT_COMMIT=' "$root/deploy-image.env" &&
  fail "no artifact must not invent a tag"
grep -q '^RIG_DEPLOY_SKIPPED=0' "$root/deploy-image.env" ||
  fail "no artifact must still deploy"

# 6. The live image is read with the app's own key when the project has one, and
# with kubectl's default otherwise.
cat >"$tmp/bin/kubectl" <<'EOF'
#!/usr/bin/env bash
printf 'registry.example/slopkit-rig/relay:%s' "${KUBECONFIG:-kubectl-default}"
EOF
sees() {
  env PATH="$tmp/bin:$PATH" "$@" bash "$root/scripts/deploy-gate.sh" |
    sed -n 's/^deploy-gate: live image .*relay:\(.*\) -> .*/\1/p'
}
[ "$(sees PUSH_DEPLOY_KUBECONFIG_SLOPKIT_RIG=/app.kubeconfig)" = /app.kubeconfig ] ||
  fail "the app's own key is not used"
[ "$(sees)" = kubectl-default ] || fail "without an app key kubectl's default must be used"

echo "deploy-gate test: ok"
