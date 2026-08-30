export type LayerDecl = {
  depends: string[];
};

/**
 * Resolve stack with depends inserted before dependers.
 * Explicit stack order is preserved for roots; deps DFS-preorder.
 */
export function resolveDepends(
  layers: Record<string, LayerDecl>,
  stack: string[],
): string[] {
  const visiting = new Set<string>();
  const done = new Set<string>();
  const out: string[] = [];

  function visit(name: string, trail: string[]): void {
    if (done.has(name)) return;
    if (visiting.has(name)) {
      throw new Error(`cycle in layer depends: ${[...trail, name].join(" → ")}`);
    }
    if (!(name in layers)) {
      throw new Error(`unknown layer '${name}'`);
    }
    visiting.add(name);
    for (const dep of layers[name].depends) {
      visit(dep, [...trail, name]);
    }
    visiting.delete(name);
    done.add(name);
    out.push(name);
  }

  for (const name of stack) {
    visit(name, []);
  }
  return out;
}
