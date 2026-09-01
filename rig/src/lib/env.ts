/** First non-empty env var. Prefer RIG_* names; KIT_* remains a fallback. */
export function envFirst(...names: string[]): string | undefined {
  for (const name of names) {
    const v = process.env[name];
    if (v && v.length > 0) return v;
  }
}
