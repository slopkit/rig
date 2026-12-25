# Seeds T3 Code's "Rig" provider into settings.json, once.
#
# Sourced by every login shell (/etc/profile), and T3's SSH launcher starts
# its server from one (`$SHELL -l -c …`), so the provider is there before T3
# reads the file. It writes `providerInstances.rig` only when the file is
# missing or empty, or is a JSON object whose `providerInstances` (an object
# or absent) has no `rig`; anything else, including a `rig` the user changed,
# is left alone. Same shape as rig box setup (rig-cli/src/rigbox/t3_settings.rs).
__rig_t3_seed() {
  command -v jq >/dev/null 2>&1 || return 0
  settings="${T3CODE_HOME:-$HOME/.t3}/userdata/settings.json"
  next=$(cat "$settings" 2>/dev/null | jq -s --arg rig "@rig@" '
    (if length == 0 then {} elif length == 1 then .[0] else null end)
    | select(type == "object")
    | select((.providerInstances // {}) | type == "object")
    | select((.providerInstances // {}) | has("rig") | not)
    | .providerInstances = ((.providerInstances // {}) + {
        rig: {
          driver: "acpRegistry",
          displayName: "Rig",
          enabled: true,
          config: { source: "local", commandPath: $rig, commandArgs: ["acp"] }
        }
      })
  ' 2>/dev/null) || return 0
  [ -n "$next" ] || return 0
  dir=$(dirname "$settings")
  mkdir -p "$dir" || return 0
  tmp=$(mktemp "$dir/.settings.json.XXXXXX") || return 0
  if printf '%s\n' "$next" > "$tmp" && chmod 600 "$tmp" && mv -f "$tmp" "$settings"; then
    :
  else
    rm -f "$tmp"
  fi
}
__rig_t3_seed
unset -f __rig_t3_seed
unset settings next dir tmp
