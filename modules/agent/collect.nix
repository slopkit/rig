# Composition collection for composed agent data. Used by eval and by harness
# layers that generate vendor files during module eval (same merge rules).
{ lib }:
{
  collectHooks =
    layers: compose: lib.concatMap (n: map (h: h // { layer = n; }) layers.${n}.hooks) compose;

  # The agent's own models come last. `effort` and `cacheLifetime` are present
  # only when set.
  collectModels =
    layers: compose: agentModels:
    lib.foldl'
      (
        acc: m:
        acc
        // lib.filterAttrs (_: v: v != null) (builtins.removeAttrs m [ "providers" ])
        // {
          providers = acc.providers // m.providers;
        }
      )
      {
        default = null;
        providers = { };
      }
      (map (n: layers.${n}.models) compose ++ [ agentModels ]);

  # Later compose entries win on the same tool name (same rule as skills).
  # Names must be OpenAI/DeepSeek function names: letters, digits, `_`, `-`.
  collectTools =
    layers: compose:
    let
      tools = lib.foldl' (acc: n: acc // layers.${n}.tools) { } compose;
      invalid = lib.filter (n: builtins.match "[a-zA-Z0-9_-]+" n == null) (lib.attrNames tools);
    in
    if invalid != [ ] then
      throw "tool name(s) must match [a-zA-Z0-9_-]+ (OpenAI/DeepSeek function names): ${builtins.toJSON invalid}"
    else
      tools;

  collectDisableNativeTools =
    layers: compose: agentDisable:
    agentDisable || lib.any (n: layers.${n}.disableNativeTools) compose;
}
