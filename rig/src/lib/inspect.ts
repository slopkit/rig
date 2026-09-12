import { evalCatalog, evalAgent, type NixLayer } from "./nix-eval.ts";

export async function inspectTarget(root: string, name: string): Promise<void> {
  const catalog = await evalCatalog(root);

  if (catalog.layers[name]) {
    const layer = catalog.layers[name];
    printLayer(layer);
    if (Object.keys(layer.secrets).length > 0) {
      console.log("--- secrets ---");
      for (const [name, s] of Object.entries(layer.secrets)) {
        const req = s.required ? " required" : "";
        const guarded = s.secret ? " secret" : "";
        console.log(`${name}${req}${guarded}: ${s.description}`);
      }
    }
    return;
  }

  if (catalog.agents[name]) {
    const agent = await evalAgent(root, name);
    console.log(`=== agent: ${name} ===`);
    console.log(`path: agents/${name}`);
    console.log(`description: ${agent.description}`);
    console.log(`stack (declared): ${agent.stackDeclared.join(" → ") || "(none)"}`);
    console.log(`stack (resolved): ${agent.stack.join(" → ")}`);
    if (agent.skills?.length) {
      console.log(`skills: ${agent.skills.map((s) => s.name).join(", ")}`);
    }
    if (agent.harnesses?.length) {
      console.log(`harnesses: ${agent.harnesses.join(", ")}`);
    }
    console.log("layers:");
    for (const n of agent.stack) {
      const l = agent.layers[n];
      if (!l) continue;
      console.log(
        `  ${n}: skills=${l.skills.length} mcp=${Object.keys(l.mcp).length} hooks=${l.hooks.length}`,
      );
    }
    return;
  }

  console.error(`error: unknown layer or agent '${name}'`);
  process.exit(1);
}

function printLayer(layer: NixLayer): void {
  console.log(`=== layer: ${layer.name} ===`);
  console.log(`path: ${layer.dir}`);
  console.log(`description: ${layer.description}`);
  if (layer.image) console.log(`image: ${layer.image}`);
  if (layer.models?.default || (layer.models?.providers && Object.keys(layer.models.providers).length)) {
    const ids = Object.keys(layer.models.providers);
    console.log(
      `models: default=${layer.models.default ?? "(none)"} providers=${ids.join(", ") || "(none)"}`,
    );
  }
  console.log(`depends: ${layer.depends.join(", ") || "(none)"}`);
  console.log(`skills: ${layer.skills.map((s) => s.name).join(", ") || "(none)"}`);
  console.log(`mcp: ${Object.keys(layer.mcp).join(", ") || "(none)"}`);
  console.log(
    `sandbox: allowNet=${layer.sandbox.networkAllow.length} denyNet=${layer.sandbox.networkDeny.length} writeAllow=${layer.sandbox.fsWriteAllow.length}`,
  );
  console.log(`files: ${layer.files.map((f) => f.path).join(", ") || "(none)"}`);
  console.log(`hooks: ${layer.hooks.map((h) => h.id).join(", ") || "(none)"}`);
  const secretNames = Object.keys(layer.secrets);
  if (secretNames.length > 0) console.log(`secrets: ${secretNames.join(", ")}`);
}

/** Resolved stack for an agent (depends expanded) via Nix eval. */
export async function stackOf(root: string, name: string): Promise<string[]> {
  try {
    const agent = await evalAgent(root, name);
    return agent.stack;
  } catch (e) {
    console.error(`error: no agent '${name}': ${String(e)}`);
    process.exit(1);
  }
}

/** Layer depends map from Nix catalog (for tests / compose helpers). */
export async function loadLayerDecls(
  root: string,
): Promise<Record<string, { depends: string[] }>> {
  const catalog = await evalCatalog(root);
  const out: Record<string, { depends: string[] }> = {};
  for (const [n, layer] of Object.entries(catalog.layers)) {
    out[n] = { depends: layer.depends };
  }
  return out;
}
