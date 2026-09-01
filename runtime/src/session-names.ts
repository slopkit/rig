/**
 * Default session names: the image name, then image-<word> in a fixed order.
 *
 * Words are the NATO phonetic alphabet (alpha…zulu). That set is already
 * muscle memory for radio / ops, has a single canonical order, and stays
 * short in `kit sessions list` — unlike prestige titles (king, warrior)
 * which have no agreed sequence.
 *
 * After zulu, another word is appended in the same order:
 * unslop-alpha-alpha, unslop-alpha-bravo, … unslop-zulu-zulu, then three words.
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

function* sessionNameCandidates(base: string): Generator<string> {
  yield base;
  for (let depth = 1; ; depth++) {
    const n = SESSION_NAME_SERIES.length;
    const total = n ** depth;
    for (let i = 0; i < total; i++) {
      const words: string[] = [];
      let x = i;
      for (let d = 0; d < depth; d++) {
        words.push(SESSION_NAME_SERIES[x % n]);
        x = Math.floor(x / n);
      }
      yield `${base}-${words.reverse().join("-")}`;
    }
  }
}

export function allocateSessionName(
  image: string,
  taken: ReadonlySet<string> | Iterable<string>,
): string {
  const base = imageNameBase(image);
  const used = taken instanceof Set ? taken : new Set(taken);
  for (const candidate of sessionNameCandidates(base)) {
    if (!used.has(candidate)) return candidate;
  }
  throw new Error(`could not allocate a session name for '${base}'`);
}
