/**
 * Named supervisors saved under `$XDG_CONFIG_HOME/rig/supervisors.json`.
 * `current` is what `runtimeFromEnv` uses when env / --supervisor is unset.
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { defaultConfigDir } from "./xdg.ts";

export type SavedSupervisor = {
  name: string;
  url: string;
  token: string;
};

export type SupervisorBook = {
  current?: string;
  supervisors: SavedSupervisor[];
};

type BookFile = {
  current?: string;
  supervisors?: Record<string, { url?: string; token?: string }>;
};

export function supervisorsPath(): string {
  return join(defaultConfigDir(), "supervisors.json");
}

export function defaultNameForUrl(url: string): string {
  try {
    return new URL(url).hostname || "supervisor";
  } catch {
    return "supervisor";
  }
}

export function emptySupervisorBook(): SupervisorBook {
  return { supervisors: [] };
}

export function loadSupervisorBook(): SupervisorBook {
  const path = supervisorsPath();
  if (!existsSync(path)) return emptySupervisorBook();
  try {
    const raw = JSON.parse(readFileSync(path, "utf8")) as BookFile;
    const supervisors = Object.entries(raw.supervisors ?? {})
      .filter(([, value]) => value?.url && value.token)
      .map(([name, value]) => ({
        name,
        url: value.url as string,
        token: value.token as string,
      }));
    return { current: raw.current, supervisors };
  } catch {
    return emptySupervisorBook();
  }
}

export function saveSupervisorBook(book: SupervisorBook): void {
  const path = supervisorsPath();
  mkdirSync(dirname(path), { recursive: true });
  const supervisors: Record<string, { url: string; token: string }> = {};
  for (const entry of book.supervisors) {
    supervisors[entry.name] = { url: entry.url, token: entry.token };
  }
  writeFileSync(
    path,
    `${JSON.stringify({ current: book.current, supervisors }, null, 2)}\n`,
  );
}

export function currentSupervisor(
  book: SupervisorBook = loadSupervisorBook(),
): SavedSupervisor | undefined {
  if (!book.current) return undefined;
  return book.supervisors.find((entry) => entry.name === book.current);
}

export function loginSupervisor(opts: {
  url: string;
  token: string;
  name?: string;
}): SavedSupervisor {
  const url = opts.url.replace(/\/$/, "");
  const name = opts.name || defaultNameForUrl(url);
  const book = loadSupervisorBook();
  const next: SavedSupervisor = { name, url, token: opts.token };
  const rest = book.supervisors.filter((entry) => entry.name !== name);
  saveSupervisorBook({ current: name, supervisors: [...rest, next] });
  return next;
}

export function switchSupervisor(name: string): SavedSupervisor {
  const book = loadSupervisorBook();
  const entry = book.supervisors.find((item) => item.name === name);
  if (!entry) {
    const known = book.supervisors.map((item) => item.name).join(", ") || "(none)";
    throw new Error(`unknown supervisor '${name}' — saved: ${known}`);
  }
  saveSupervisorBook({ ...book, current: name });
  return entry;
}

export function formatSupervisorList(book: SupervisorBook = loadSupervisorBook()): string {
  if (book.supervisors.length === 0) return "(no supervisors)";
  return book.supervisors
    .map((entry) => {
      const mark = entry.name === book.current ? "*" : " ";
      return `${mark} ${entry.name}  ${entry.url}`;
    })
    .join("\n");
}

export async function switchPreview(opts: {
  book?: SupervisorBook;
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
  const book = opts.book ?? loadSupervisorBook();
  const lines = ["Supervisors:", formatSupervisorList(book)];
  const current = currentSupervisor(book);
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
