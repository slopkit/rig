export type ErrorContext = {
  command?: string;
  target?: string;
  agent?: string;
  layer?: string;
  availableLayers?: string[];
};

function detail(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function targetLabel(context: ErrorContext): string {
  return [context.command, context.target, context.layer ? `(layer '${context.layer}')` : ""]
    .filter(Boolean)
    .join(" ");
}

function missingLayer(name: string, context: ErrorContext): string {
  const available = context.availableLayers?.length
    ? `\navailable: ${context.availableLayers.join(", ")}`
    : "";
  return [
    `layer '${name}' is not in this workspace`,
    `add it from a registry: rig add ${name}@latest`,
    `or create it locally: rig new layer ${name}`,
    available,
  ]
    .filter(Boolean)
    .join("\n");
}

function knownNixMessage(stderr: string, context: ErrorContext): string | undefined {
  const variable = stderr.match(/undefined variable ['"]([^'"]+)['"]/i);
  const missingAttribute = stderr.match(
    /attribute ['"]([^'"]+)['"] (?:missing|不存在)|attribute ['"]([^'"]+)['"] not found/i,
  );
  const name = variable?.[1] ?? missingAttribute?.[1] ?? missingAttribute?.[2];
  if (
    /attribute ['"]?(?:x86_64|aarch64|arm|i686)[^'"]*['"]? missing|system.*(?:unsupported|not found)/i.test(
      stderr,
    )
  ) {
    return `unsupported system for ${context.target ?? "this build"}; use the host system or build with an explicit supported \`--system\``;
  }
  const namesLayer =
    Boolean(name) &&
    (context.layer === name ||
      new RegExp(`(?:layers?|layer)\\s*[.:'"]\\s*${name}\\b`, "i").test(stderr));
  if (name && namesLayer) {
    return missingLayer(context.layer ?? name, context);
  }

  if (/cycle detected|cycle in layer|layer cycle/i.test(stderr)) {
    const cycle = stderr.match(/(?:layer )?cycle(?: detected)?[: ]+(.+)/i)?.[1];
    return cycle ? `layer cycle: ${cycle.trim()}` : "layer dependency cycle detected";
  }
  if (/defined twice|duplicate.*(?:layer|name)|already declared/i.test(stderr)) {
    return stderr.trim();
  }
  if (/has no ['"]layer['"] output|does not provide.*['"]layer['"]/i.test(stderr)) {
    const input = stderr.match(/(?:input|flake input) ['"]([^'"]+)['"]/i)?.[1] ?? context.layer;
    return input
      ? `flake input '${input}' has no 'layer' output`
      : "flake input has no 'layer' output";
  }
  if (/narhash|nar hash|hash mismatch|does not match.*lock/i.test(stderr)) {
    return "archive does not match the card lock; run `rig add` again to refresh the lock";
  }
  if (/no flake\.nix|flake\.nix.*not found|not a flake/i.test(stderr)) {
    return "not a workspace; create one with `rig new workspace`";
  }
  if (/input ['"]?([^'"\s]+)['"]?.*(?:does not exist|not found|missing)/i.test(stderr)) {
    const input = stderr.match(/input ['"]?([^'"\s]+)['"]?/i)?.[1];
    return input
      ? `missing flake input '${input}'; add it with \`rig add ${input}@latest\``
      : "missing flake input; add the layer with `rig add <layer>@latest`";
  }
  if (/is unfree|unfree package|allowUnfree/i.test(stderr)) {
    const pkg = stderr.match(/(?:package|derivation)\s+[‘'"]?([^’'"\s]+)[’'"]?/i)?.[1];
    return pkg
      ? `unfree package '${pkg}' is not allowed; remove it or enable it in the layer`
      : "an unfree package is not allowed; remove it or enable it in the layer";
  }
  return undefined;
}

export function mapNixFailure(stderr: string, context: ErrorContext = {}): string {
  const known = knownNixMessage(stderr, context);
  if (known) return known;
  const prefix = targetLabel(context);
  return prefix ? `while ${prefix}:\n${stderr.trim()}` : stderr.trim();
}

export function formatRigError(error: unknown, context: ErrorContext = {}): string {
  const message = detail(error).trim();
  if (/^while (?:rig|nix)\b/i.test(message)) return message;
  if (
    /undefined variable|attribute .*missing|cycle|duplicate|defined twice|no ['"]?layer['"] output|missing flake input|narhash|nar hash|card lock|no flake\.nix|unfree|unsupported system/i.test(
      message,
    )
  ) {
    return mapNixFailure(message, context);
  }
  if (/requires a workspace flake\.nix/i.test(message)) {
    return `${message}\ncreate one with \`rig new workspace\``;
  }
  const notFound = message.match(/\b(?:HTTP )?404\b.*?(https?:\/\/([^/\s]+)\/(?:layers|agents)\/([^/@\s]+))/i);
  if (notFound && /\/layers\//i.test(notFound[1])) {
    return `no layer '${notFound[3]}' at ${notFound[2]}; check the ref or use \`rig add ${notFound[3]}@latest\``;
  }
  const host = message.match(/(?:ENOTFOUND|EAI_AGAIN|could not resolve|failed to fetch).*?(?:https?:\/\/)?([A-Za-z0-9.-]+)/i);
  if (host) return `could not reach host ${host[1]}; check the registry URL and network connection`;
  if (/unfree package|is unfree|allowUnfree/i.test(message)) {
    return knownNixMessage(message, context) ?? message;
  }
  return context.command ? mapNixFailure(message, context) : message;
}

