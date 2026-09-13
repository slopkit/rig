/**
 * Default session names: the image name, then image-<word> in a fixed order.
 *
 * Words are the NATO phonetic alphabet (alpha…zulu). That set is already
 * muscle memory for radio / ops, has a single canonical order, and stays
 * short in `rig session list` — unlike prestige titles (king, warrior)
 * which have no agreed sequence.
 *
 * After zulu, another word is appended in the same order:
 * deepwriter-alpha-alpha, deepwriter-alpha-bravo, … then three words.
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

/** Last path segment, strip @tag or :tag. `deepwriter` / `…/agents/deepwriter:latest`. */
export function imageNameBase(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error("image name is empty");
  const noAt = trimmed.includes("@")
    ? trimmed.slice(0, trimmed.lastIndexOf("@"))
    : trimmed;
  const slash = noAt.lastIndexOf("/");
  let leaf = slash >= 0 ? noAt.slice(slash + 1) : noAt;
  const colon = leaf.lastIndexOf(":");
  if (colon >= 0) leaf = leaf.slice(0, colon);
  leaf = leaf.replace(/[^A-Za-z0-9._-]/g, "");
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

export function allocateFromBase(
  base: string,
  taken: ReadonlySet<string> | Iterable<string>,
): string {
  const used = taken instanceof Set ? taken : new Set(taken);
  for (const candidate of sessionNameCandidates(base)) {
    if (!used.has(candidate)) return candidate;
  }
  throw new Error(`could not allocate a session name for '${base}'`);
}

export function allocateSessionName(
  image: string,
  taken: ReadonlySet<string> | Iterable<string>,
): string {
  return allocateFromBase(imageNameBase(image), taken);
}

const NATO = new Set<string>(SESSION_NAME_SERIES);

/** `canonical` or `canonical-alpha` / `canonical-alpha-bravo` / … */
export function isNatoSibling(canonical: string, name: string): boolean {
  if (name === canonical) return true;
  const prefix = `${canonical}-`;
  if (!name.startsWith(prefix)) return false;
  const parts = name.slice(prefix.length).split("-");
  return parts.length > 0 && parts.every((part) => NATO.has(part));
}
