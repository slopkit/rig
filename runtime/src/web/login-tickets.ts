/** One-time tickets that the CLI prints on session links. Redeeming one
 *  sets the page cookie to the runtime API token. */

export type LoginTicketStore = {
  issue(): string;
  redeem(token: string): boolean;
};

const DEFAULT_TTL_MS = 15 * 60 * 1000;

export function createLoginTicketStore(opts?: {
  ttlMs?: number;
  now?: () => number;
}): LoginTicketStore {
  const ttlMs = opts?.ttlMs ?? DEFAULT_TTL_MS;
  const now = opts?.now ?? Date.now;
  const tickets = new Map<string, number>();
  return {
    issue() {
      const token = Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString(
        "base64url",
      );
      tickets.set(token, now() + ttlMs);
      return token;
    },
    redeem(token: string) {
      const expires = tickets.get(token);
      tickets.delete(token);
      if (expires === undefined) return false;
      return now() < expires;
    },
  };
}
