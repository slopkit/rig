# Which memory this session has, and where it lives. Sourced by the memory
# layer's `mem` and `ask` services (writeShellApplication: errexit, nounset
# and pipefail are on), so both open the same store.
#
# Exports MEM_SYSTEM: `none`, `flat-wiki` or `tiered`; with a store, also
# MEM_ROOT, MEM_REMOTE and MEM_GIT_TOKEN.
#
# KIT_MEMORY_BACKEND=layer (set at session create for a group in
# KIT_MEMORY_LAYER_GROUPS): the group's kit-memory-flat-wiki repo, cloned
# into $MEM_ROOT on first use, pushed with the session's GitLab token.
# Otherwise `none`, so a session without memory clones nothing; that is also
# what runs when rig warms the services at build time.
#
# KIT_MEMORY_SYSTEM=tiered (set with the layer at create for a project in
# KIT_MEMORY_TIERED_PROJECTS): mem's tiered system from the group's
# kit-memory-tiered repo instead (KIT_MEMORY_TIERED_PROJECT).
# KIT_MEMORY_PROJECT names the flat-wiki repo, so it does not apply there.
if [ "${KIT_MEMORY_BACKEND:-}" != "layer" ]; then
  # mem refuses `--system none` with a remote preset.
  unset MEM_REMOTE MEM_BRANCH MEM_GIT_TOKEN
  export MEM_SYSTEM=none
else
  # The runtime sets the CA bundle for git; a session without it still verifies.
  if [ -z "${GIT_SSL_CAINFO:-}" ] && [ -f /etc/ssl/certs/ca-bundle.crt ]; then
    export GIT_SSL_CAINFO=/etc/ssl/certs/ca-bundle.crt
  fi
  MEM_SYSTEM=flat-wiki
  mem_project=${KIT_MEMORY_PROJECT:-kit-memory-flat-wiki}
  if [ "${KIT_MEMORY_SYSTEM:-}" = "tiered" ]; then
    MEM_SYSTEM=tiered
    mem_project=${KIT_MEMORY_TIERED_PROJECT:-kit-memory-tiered}
  fi
  export MEM_SYSTEM
  export MEM_ROOT="${MEM_ROOT:-$HOME/.mem/$MEM_SYSTEM}"
  # The group resolves as agency's memoryGroupFromEnv does: KIT_MEMORY_GROUP,
  # CI_PROJECT_NAMESPACE, the dirname of CI_PROJECT_PATH, then slopkit.
  mem_group=${KIT_MEMORY_GROUP:-${CI_PROJECT_NAMESPACE:-}}
  if [ -z "$mem_group" ]; then
    mem_path=${CI_PROJECT_PATH:-}
    case "$mem_path" in
      ?*/*) mem_group=${mem_path%/*} ;;
    esac
  fi
  export MEM_REMOTE="${MEM_REMOTE:-https://${GITLAB_HOST:-gitlab.techtailors.net}/${mem_group:-slopkit}/${mem_project}.git}"
  # mem hands the token to git through an env-only credential helper.
  export MEM_GIT_TOKEN="${MEM_GIT_TOKEN:-${GITLAB_TOKEN:-}}"
fi
