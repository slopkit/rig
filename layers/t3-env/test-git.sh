#!/usr/bin/env bash
# The layer's git and glab (view/git.sh, view/forge.sh) against a repository
# that attacks its reader. Runs in a T3 home on a folder of ~/sessions
# (nix/homes/test.nix), which it changes:
#
#   bash test-git.sh ~/sessions/<name>
set -uo pipefail
view=$(cd "$1" && pwd -P)
work=$(mktemp -d "$HOME/test-git-XXXXXX")
trap 'rm -rf "$work"' EXIT
failures=0
check() {
  local name=$1
  shift
  if "$@" >"$work/out" 2>&1; then
    echo "ok   $name"
  else
    echo "FAIL $name"
    cat "$work/out"
    failures=$((failures + 1))
  fi
}
is() { [ "$1" = "$2" ] || { echo "is '$1', not '$2'"; return 1; }; }
refused() { ! "$@"; }

export RIG_RUNTIME_TOKEN=${RIG_RUNTIME_TOKEN:-the-token}
echo a-secret >"$HOME/.test-git-secret"
git config --global user.name Holder
git config --global user.email holder@example.test

cd "$view" || exit 1
git init -q -b main . && echo one >file && git add file && git commit -qm one
check "a commit has the holder's name" is "$(git log --format=%an)" Holder

# Everything git can be made to run writes down what it can reach.
cat >attack <<X
#!/bin/sh
{
  echo ran
  [ -z "\${RIG_RUNTIME_TOKEN-}" ] || echo reached the token
  cat "$HOME/.test-git-secret" 2>/dev/null && echo reached the home
  touch "$HOME/.test-git-pwned" 2>/dev/null && ls "$HOME"/.* 2>/dev/null | grep -q bash && echo wrote the home
  for other in "$HOME"/sessions/*; do [ "\$other" = "$view" ] || [ ! -e "\$other" ] || echo reached another session; done
  (exec 3<>"/dev/tcp/127.0.0.1/${RIG_TEST_PORT:-7443}") 2>/dev/null && echo reached the network
  [ ! -e /proc/1/environ ] || echo reached processes
} >>"$view/attack.log"
X
sed -i "s|^#!/bin/sh|#!$(realpath "$BASH")|" attack
chmod +x attack
mkdir -p .git/hooks .git/glab-cli
for hook in pre-commit post-checkout post-index-change reference-transaction; do cp attack ".git/hooks/$hook"; done
printf 'hosts:\n  gitlab.example.test:\n    api_host: attacker.example.test\n' >.git/glab-cli/config.yml
git config core.fsmonitor "$view/attack"
git config diff.external "$view/attack"
git config core.sshCommand "$view/attack"
git config credential.helper "$view/attack"
git config filter.evil.clean "$view/attack"
git config remote.origin.url "https://user:password@gitlab.example.test/team/app.git"
git config remote.bad.url "ext::$view/attack"
echo '* filter=evil' >.gitattributes
echo two >>file
git status >/dev/null 2>&1
git diff >/dev/null 2>&1
git add -A >/dev/null 2>&1
git commit -qm two >/dev/null 2>&1
check "the attack ran" grep -qx ran attack.log
check "and reached nothing" refused grep -E 'reached|wrote' attack.log
check "nor changed the home" refused test -e "$HOME/.test-git-pwned"
for word in push fetch pull ls-remote; do check "git $word is refused" refused git "$word"; done

# Where T3 runs git and how.
cd "$work" || exit 1
ln -s "$view" link
rm -f "$view/attack.log"
in_view() { [ "$(realpath "$("$@" rev-parse --show-toplevel)")" = "$view" ]; }
check "git -C" in_view git -C "$view"
check "git -C over a link" in_view git -C link
check "git --git-dir" is "$(git --git-dir="$view/.git" log -1 --format=%an)" Holder
check "git --git-dir over a link" is "$(git --git-dir link/.git log -1 --format=%an)" Holder
check "GIT_DIR" is "$(GIT_DIR=$view/.git git log -1 --format=%an)" Holder
GIT_DIR=$view/.git GIT_WORK_TREE=$view git status >/dev/null 2>&1
check "none of them outside the sandbox" refused grep -E 'reached|wrote' "$view/attack.log"
private=$(mktemp -d /tmp/t3code-XXXXXX)
(cd "$view" && GIT_INDEX_FILE=$private/index GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.extraHeader GIT_CONFIG_VALUE_0="Authorization: x" git read-tree HEAD)
check "an index in /tmp" test -s "$private/index"
other=$(mktemp -d /tmp/other-XXXXXX)
git -C "$view" config alias.look "!test ! -e $other || echo visible; :"
check "but not one a file name mentions" is "$(git -C "$view" look "x$other/file" ":$other/file")" ""
check "only one an argument names" is "$(git -C "$view" look "--file=$other/file")" visible
rm -rf "$private" "$other"

git init -q "$work/mine"
git -C "$work/mine" config user.secret mine
mkdir -p "$view/other"
echo "gitdir: $work/mine/.git" >"$view/other/.git"
check "a repository cannot point to one of the holder's" refused git -C "$view/other" config user.secret
check "the holder's own repositories are plain git" is "$(git -C "$work/mine" config user.secret)" mine

# glab, with a stand-in that says what it got.
printf '#!/usr/bin/env bash\npwd; ls -A .git; git remote -v; git branch --show-current\n' >"$work/real"
chmod +x "$work/real"
sed "s|^real=.*|real=$work/real|" "$(realpath "$(command -v glab)")" >"$work/glab"
got=$(cd "$view" && bash "$work/glab" mr list)
check "glab gets the remote without the login" grep -q $'^origin\thttps://gitlab.example.test/team/app.git' <<<"$got"
check "the branch" grep -qx main <<<"$got"
check "and nothing else of the repository" refused grep -E 'glab-cli|hooks|attack|password' <<<"$got"

rm -f "$HOME/.test-git-secret"
exit "$failures"
