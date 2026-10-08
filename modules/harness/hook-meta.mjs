// Shared `KIT_HOOK_META` encoding for the JS harness surfaces that run portable
// hooks (the OpenCode plugin and the Flue warm service). Claude Code reads its
// hook payload from stdin instead, so it does not use this module.
//
// One source of truth: `layers/opencode/files.nix` materializes this file next
// to the generated plugin, and the flue layer installs it alongside the warm
// service, so the 64 KiB bound and the drop order never drift.
//
// execve rejects one env string over MAX_ARG_STRLEN (128 KiB), and a tool arg
// can be that big (write content, a heredoc command), so bound the payload:
// drop `output` first, then everything but the hook identity. Hooks must treat
// a missing field as "no detail available".
export const MAX_META_BYTES = 64 * 1024;

export function encodeMeta(meta) {
  const encoded = JSON.stringify(meta);
  if (encoded === undefined || Buffer.byteLength(encoded) <= MAX_META_BYTES) {
    return encoded;
  }
  const rest = { ...meta };
  delete rest.output;
  const trimmed = JSON.stringify({ ...rest, output: null, outputOmitted: true });
  if (Buffer.byteLength(trimmed) <= MAX_META_BYTES) return trimmed;
  return JSON.stringify({ hook: meta.hook, layer: meta.layer, metaOmitted: true });
}
