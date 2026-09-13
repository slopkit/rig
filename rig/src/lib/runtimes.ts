/**
 * Named runtimes saved under `$XDG_CONFIG_HOME/rig/runtimes.json`.
 * `current` is what `runtimeFromEnv` uses when env / --runtime is unset.
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { defaultConfigDir } from "./xdg.ts";

export type SavedRuntime = {
  name: string;
  url: string;
  token: string;
};

export type RuntimeBook = {
  current?: string;
  runtimes: SavedRuntime[];
};

type BookFile = {
  current?: string;
  runtimes?: Record<string, { url?: string; token?: string }>;
};

export function runtimesPath(): string {
  return join(defaultConfigDir(), "runtimes.json");
}

export function defaultNameForUrl(url: string): string {
  try {
    return new URL(url).hostname || "runtime";
  } catch {
    return "runtime";
  }
}

export function emptyRuntimeBook(): RuntimeBook {
  return { runtimes: [] };
}

export function loadRuntimeBook(): RuntimeBook {
  const path = runtimesPath();
  if (!existsSync(path)) return emptyRuntimeBook();
  try {
    const raw = JSON.parse(readFileSync(path, "utf8")) as BookFile;
    const runtimes = Object.entries(raw.runtimes ?? {})
      .filter(([, value]) => value?.url && value.token)
      .map(([name, value]) => ({
        name,
        url: value.url as string,
        token: value.token as string,
      }));
    return { current: raw.current, runtimes };
  } catch {
    return emptyRuntimeBook();
  }
}

export function saveRuntimeBook(book: RuntimeBook): void {
  const path = runtimesPath();
  mkdirSync(dirname(path), { recursive: true });
  const runtimes: Record<string, { url: string; token: string }> = {};
  for (const entry of book.runtimes) {
    runtimes[entry.name] = { url: entry.url, token: entry.token };
  }
  writeFileSync(
    path,
    `${JSON.stringify({ current: book.current, runtimes }, null, 2)}\n`,
  );
}

export function currentRuntime(
  book: RuntimeBook = loadRuntimeBook(),
): SavedRuntime | undefined {
  if (!book.current) return undefined;
  return book.runtimes.find((entry) => entry.name === book.current);
}

export function loginRuntime(opts: {
  url: string;
  token: string;
  name?: string;
}): SavedRuntime {
  const url = opts.url.replace(/\/$/, "");
  const name = opts.name || defaultNameForUrl(url);
  const book = loadRuntimeBook();
  const next: SavedRuntime = { name, url, token: opts.token };
  const rest = book.runtimes.filter((entry) => entry.name !== name);
  saveRuntimeBook({ current: name, runtimes: [...rest, next] });
  return next;
}

export function switchRuntime(name: string): SavedRuntime {
  const book = loadRuntimeBook();
  const entry = book.runtimes.find((item) => item.name === name);
  if (!entry) {
    const known = book.runtimes.map((item) => item.name).join(", ") || "(none)";
    throw new Error(`unknown runtime '${name}' — saved: ${known}`);
  }
  saveRuntimeBook({ ...book, current: name });
  return entry;
}

export function formatRuntimeList(book: RuntimeBook = loadRuntimeBook()): string {
  if (book.runtimes.length === 0) return "(no runtimes)";
  return book.runtimes
    .map((entry) => {
      const mark = entry.name === book.current ? "*" : " ";
      return `${mark} ${entry.name}  ${entry.url}`;
    })
    .join("\n");
}

export async function switchPreview(opts: {
  book?: RuntimeBook;
  listSessions?: () => Promise<
    Array<{
      id: string;
      name?: string;
      agent: string;
      backend: string;
      status: string;
      progress?: string;
    }>
  >;
}): Promise<string> {
  const book = opts.book ?? loadRuntimeBook();
  const lines = ["Runtimes:", formatRuntimeList(book)];
  const current = currentRuntime(book);
  if (current && opts.listSessions) {
    try {
      const sessions = await opts.listSessions();
      lines.push("", `Sessions on ${current.name}:`, formatSessionRows(sessions));
    } catch (e) {
      lines.push(
        "",
        `rig: could not list sessions on ${current.name}: ${e instanceof Error ? e.message : String(e)}`,
      );
    }
  }
  return lines.join("\n");
}

export function formatSessionRows(
  sessions: Array<{
    id: string;
    name?: string;
    agent: string;
    backend: string;
    status: string;
    progress?: string;
  }>,
): string {
  if (sessions.length === 0) return "(no sessions)";
  return sessions
    .map((session) => {
      const progress = session.progress ? `  ${session.progress}` : "";
      return `${session.id}  ${session.name ?? "-"}  ${session.agent}  ${session.backend}  ${session.status}${progress}`;
    })
    .join("\n");
}
