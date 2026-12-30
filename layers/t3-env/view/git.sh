#!@bash@
# `git` in a T3 home.
#
# The repositories in ~/sessions belong to other sessions, and a repository can
# name programs that git runs (core.fsmonitor, hooks, filters, diff.external).
# Their files look like this user's own, so git's ownership check does not help.
# So git runs there in a sandbox of its own: that session's files, git and nothing
# else. No network, no token, no home. Fetching and pushing are the session's.
#
# Anywhere else this is plain git.
git=@git@
sessions=${RIG_VIEW_SESSIONS:-$HOME/sessions}

# The real directory of $1 seen from $dir, as far as it exists.
resolve() { (cd "$dir" 2>/dev/null && cd -- "$1" 2>/dev/null && pwd -P); }
views=()
dir=$(pwd -P)
base=$(cd "$sessions" 2>/dev/null && pwd -P) || exec "$git" "$@"
note() {
  local rest=${1#"$base"/}
  [ "$rest" != "$1" ] || return 0
  local view=$base/${rest%%/*} known
  for known in "${views[@]}"; do [ "$known" != "$view" ] || return 0; done
  views+=("$view")
}
note_path() {
  local at
  if at=$(resolve "$1") || at=$(resolve "$(dirname -- "$1")"); then note "$at"; fi
}

# Git's own options before the command say where it works. The sandbox starts
# elsewhere, so what they name becomes absolute.
args=("$@")
command=
for ((i = 0; i < ${#args[@]}; i++)); do
  case ${args[i]} in
    -C)
      i=$((i + 1))
      if ! at=$(resolve "${args[i]-}"); then exec "$git" "$@"; fi
      dir=$at args[i]=$at
      ;;
    --git-dir | --work-tree)
      i=$((i + 1))
      note_path "${args[i]-}"
      if at=$(resolve "${args[i]-}"); then args[i]=$at; fi
      ;;
    --git-dir=* | --work-tree=*)
      note_path "${args[i]#*=}"
      if at=$(resolve "${args[i]#*=}"); then args[i]=${args[i]%%=*}=$at; fi
      ;;
    -c | --namespace | --super-prefix | --config-env | --exec-path) i=$((i + 1)) ;;
    -*) ;;
    *) command=${args[i]}; break ;;
  esac
done
note "$dir"
[ -z "${GIT_DIR-}" ] || note_path "$GIT_DIR"
[ -z "${GIT_WORK_TREE-}" ] || note_path "$GIT_WORK_TREE"
[ -z "${GIT_COMMON_DIR-}" ] || note_path "$GIT_COMMON_DIR"
[ ${#views[@]} -gt 0 ] || exec "$git" "$@"

case $command in
  push | fetch | pull | clone | ls-remote)
    echo "git $command: this repository belongs to a session, and this home gives it no network or login. Ask the session to do it." >&2
    exit 128
    ;;
esac

env=(--setenv HOME /home/agent --setenv PATH /bin --setenv LANG "${LANG:-C.UTF-8}" --setenv GIT_PAGER cat --setenv GIT_TERMINAL_PROMPT 0)
binds=()
shown=" "
# Files T3 hands to git (a private index, a message) are in folders of /tmp. Only
# a value that is such a path counts, alone or behind `option=`: arguments also
# hold names of the repository's files.
show() {
  local part at
  for part in "$@"; do
    [[ $part =~ ^(-?-?[A-Za-z][A-Za-z.-]*=)?(/tmp/[^/[:space:]]+)(/|$) ]] || continue
    at=${BASH_REMATCH[2]}
    [ -O "$at" ] && [ ! -L "$at" ] && [[ $shown != *" $at "* ]] || continue
    case $at in /tmp/. | /tmp/..) continue ;; esac
    binds+=(--bind "$at" "$at")
    shown+="$at "
  done
}
count=0
for name in "${!GIT_@}"; do
  case $name in
    GIT_CONFIG_COUNT | GIT_CONFIG_KEY_* | GIT_CONFIG_VALUE_* | GIT_CONFIG_PARAMETERS | GIT_CONFIG_GLOBAL | GIT_CONFIG_SYSTEM) ;;
    GIT_PAGER | GIT_TERMINAL_PROMPT | GIT_ASKPASS | GIT_SSH* | GIT_EXEC_PATH | GIT_TRACE* | GIT_EDITOR | GIT_SEQUENCE_EDITOR | GIT_PROXY*) ;;
    *)
      env+=(--setenv "$name" "${!name}")
      IFS=: read -r -a list <<<"${!name}"
      show "${list[@]}"
      ;;
  esac
done
for ((i = 0; i < ${GIT_CONFIG_COUNT:-0}; i++)); do
  key=GIT_CONFIG_KEY_$i value=GIT_CONFIG_VALUE_$i
  name=${!key-}
  case ${name,,} in *extraheader* | *credential* | *askpass* | *sshcommand* | *proxy* | *token*) continue ;; esac
  env+=(--setenv "GIT_CONFIG_KEY_$count" "${!key-}" --setenv "GIT_CONFIG_VALUE_$count" "${!value-}")
  show "${!value-}"
  count=$((count + 1))
done
case $command in
  commit | merge | rebase | cherry-pick | revert | stash | tag | am | notes | commit-tree)
    # The holder's name goes in, their configuration does not.
    for key in user.name user.email; do
      value=$("$git" config --global --get "$key") || continue
      env+=(--setenv "GIT_CONFIG_KEY_$count" "$key" --setenv "GIT_CONFIG_VALUE_$count" "$value")
      count=$((count + 1))
    done
    ;;
esac
env+=(--setenv GIT_CONFIG_COUNT "$count")
show "${args[@]}"
for view in "${views[@]}"; do binds+=(--bind "$view" "$view"); done
start=${views[0]}
for view in "${views[@]}"; do case $dir/ in "$view"/*) start=$dir ;; esac; done

roots=()
for at in /bin /usr /lib /lib64; do [ ! -e "$at" ] || roots+=(--ro-bind "$at" "$at"); done
exec @bwrap@ --unshare-all --die-with-parent --new-session --cap-drop ALL --clearenv "${env[@]}" \
  --ro-bind /nix/store /nix/store "${roots[@]}" --dev /dev --tmpfs /tmp --dir /home/agent "${binds[@]}" \
  --chdir "$start" -- "$git" "${args[@]}"
