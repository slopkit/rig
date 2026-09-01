/**
 * Default session names: the image name, then image-<word> in a fixed order.
 *
 * Words are the NATO phonetic alphabet (alpha…zulu). That set is already
 * muscle memory for radio / ops, has a single canonical order, and stays
 * short in `kit sessions list` — unlike prestige titles (king, warrior)
 * which have no agreed sequence.
 *
 * After zulu, the same list repeats with a generation suffix: unslop-alpha-2.
 */
export const SESSION_NAME_SERIES = [
  "alpha",
  "bravo",
  "charlie",
  "delta",
  "echo",
  "foxtrot",
  "golf",
  "hotel",
  "india",
  "juliet",
  "kilo",
  "lima",
  "mike",
  "november",
  "oscar",
  "papa",
  "quebec",
  "romeo",
  "sierra",
  "tango",
  "uniform",
  "victor",
  "whiskey",
  "xray",
  "yankee",
  "zulu",
] as const;

/** Last path segment, strip @tag. `unslop` / `unslop-sample` / `s3://…/agents/unslop@1`. */
export function imageNameBase(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error("image name is empty");
  const body = trimmed.includes("@")
    ? trimmed.slice(0, trimmed.lastIndexOf("@"))
    : trimmed;
  const slash = Math.max(body.lastIndexOf("/"), body.lastIndexOf(":"));
  const leaf = (slash >= 0 ? body.slice(slash + 1) : body).replace(/[^A-Za-z0-9._-]/g, "");
  if (!leaf) throw new Error(`cannot derive a session name from '${raw}'`);
  return leaf;
}

export function allocateSessionName(
  image: string,
  taken: ReadonlySet<string> | Iterable<string>,
): string {
  const base = imageNameBase(image);
  const used = taken instanceof Set ? taken : new Set(taken);
  if (!used.has(base)) return base;
  for (let gen = 1; ; gen++) {
    const suffix = gen === 1 ? "" : `-${gen}`;
    for (const word of SESSION_NAME_SERIES) {
      const candidate = `${base}-${word}${suffix}`;
      if (!used.has(candidate)) return candidate;
    }
  }
}
