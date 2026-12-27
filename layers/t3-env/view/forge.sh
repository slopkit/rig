#!@bash@
# `@name@` in a T3 home.
#
# It reads the repository it runs in, and glab also a config file in there
# (.git/glab-cli) that can say where the holder's login is sent. So for a
# repository in ~/sessions it runs in a stand-in: an empty repository on the same
# branch with the same remotes, both checked.
real=@real@
sessions=$(cd "${RIG_VIEW_SESSIONS:-$HOME/sessions}" 2>/dev/null && pwd -P) || exec "$real" "$@"
here=$(pwd -P)
case $here/ in "$sessions"/?*) ;; *) exec "$real" "$@" ;; esac
case "${1-} ${2-}" in
  "mr checkout" | "pr checkout" | "repo clone" | "repo fork" | "repo sync")
    echo "@name@ $1 $2: this repository belongs to a session. Ask the session to do it." >&2
    exit 1
    ;;
esac

stand=$(mktemp -d "${TMPDIR:-/tmp}/rig-@name@-XXXXXX") || exit 1
trap 'rm -rf "$stand"' EXIT
branch=$(@view_git@ symbolic-ref --quiet --short HEAD 2>/dev/null) || branch=
[[ $branch =~ ^[A-Za-z0-9_][A-Za-z0-9._/+@#-]*$ ]] && @git@ check-ref-format --branch "$branch" >/dev/null 2>&1 || branch=detached
@git@ init --quiet --template= --initial-branch "$branch" "$stand" || exit 1
while read -r key url; do
  name=${key#remote.} name=${name%.url}
  [[ $name =~ ^[A-Za-z0-9_][A-Za-z0-9._-]*$ ]] || continue
  host='[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?' path='[A-Za-z0-9_][A-Za-z0-9._~/-]*'
  if [[ $url =~ ^https?://([^/@]*@)?($host(:[0-9]+)?)/($path)$ ]]; then
    # shellcheck disable=SC2001
    url="https://$(sed 's|^https\{0,1\}://\([^/@]*@\)\{0,1\}||' <<<"$url")"
  elif ! [[ $url =~ ^(ssh://)?git@$host(:[0-9]+)?[:/]$path$ ]]; then
    continue
  fi
  @git@ -C "$stand" config "remote.$name.url" "$url"
  @git@ -C "$stand" config "remote.$name.fetch" "+refs/heads/*:refs/remotes/$name/*"
done < <(@view_git@ config --local --get-regexp '^remote\..*\.url$' 2>/dev/null)
if @git@ -C "$stand" config remote.origin.url >/dev/null; then
  @git@ -C "$stand" config "branch.$branch.remote" origin
  @git@ -C "$stand" config "branch.$branch.merge" "refs/heads/$branch"
fi
cd "$stand" || exit 1
"$real" "$@"
