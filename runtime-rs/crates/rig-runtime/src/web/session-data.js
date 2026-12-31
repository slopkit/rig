/**
 * The session page's data, for `<slopkit-chat>`: this runtime's session routes
 * and its `_rig/*` updates, turned into what the element's `setSession` takes.
 *
 * Served at `/assets/session-data.js`, so a page elsewhere that shows a session
 * of this runtime imports the module that fits the runtime's version.
 */

/**
 * Fill `chat`'s panes with a session. The token rides only in the authorization
 * header; without one the requests use the page's own cookie.
 *
 * Returns `notify`, which takes a `_rig/*` notification of the ACP socket.
 */
export function showSession(chat, { baseUrl, sessionId, token }) {
  const session = { baseUrl, sessionId, token };
  chat.setSession({
    sessionId,
    files: {
      async list({ root }) {
        return pathsFrom(await requestSessionJson(session, "/files", root ? { root: 1 } : {}));
      },
      read: (path) => requestSessionJson(session, "/file", { path }),
    },
  });
  void Promise.all([
    requestSessionJson(session, "/context"),
    requestSessionJson(session, "/git/status"),
    requestSessionJson(session, "/git/diff"),
  ]).then(([context, git, diff]) => {
    chat.setSession(mergeRemote({}, context, git, diff));
  });
  return {
    notify({ method, params }) {
      chat.setSession(mergeRigUpdate({}, { ...params, sessionUpdate: method }));
      // The runtime sends the context after a turn settles. When the
      // `session/prompt` response is lost, this idle status is the only signal
      // that the turn ended; without it every later message queues.
      if (method === "_rig/session_context" && params?.status === "idle") chat.finishTurn();
    },
  };
}

/**
 * Read one session-scoped endpoint and return its parsed body, or null.
 *
 * `route` is what follows `/v1/sessions/<id>`. Nothing is sent without a base
 * URL and a session id, and every failure — a non-ok status, a thrown request,
 * an unparsable body — comes back as null rather than an error.
 */
export async function requestSessionJson({ baseUrl, sessionId, token }, route, query = {}) {
  if (!baseUrl || !sessionId) return null;
  const headers = {};
  if (token) headers.authorization = `Bearer ${token}`;
  try {
    const response = await fetch(
      `${baseUrl}/v1/sessions/${sessionId}${route}${searchOf(query)}`,
      { headers },
    );
    return response.ok ? await response.json() : null;
  } catch {
    return null;
  }
}

/** `?root=1`, `?path=a%20b`, or nothing, with each value encoded once. */
function searchOf(query) {
  const parts = Object.entries(query)
    .filter(([, value]) => value !== undefined)
    .map(([key, value]) => `${key}=${encodeURIComponent(String(value))}`);
  return parts.length > 0 ? `?${parts.join("&")}` : "";
}

/**
 * The paths in a `/files` body, or null when the body cannot be trusted.
 *
 * A 200 without a `files` array is a failure like any other: the pane keeps its
 * loading copy and retries on the next open. `{files: []}` is a real answer —
 * the session has no files — and must not retry.
 */
function pathsFrom(body) {
  const files = body !== null && typeof body === "object" ? body.files : undefined;
  if (!Array.isArray(files)) return null;
  // A tree with a non-string entry is broken, not partly usable.
  return files.every((path) => typeof path === "string") ? files : null;
}

function asRecord(value) {
  return value && typeof value === "object" ? value : null;
}

/** Normalize a context payload (pair array or object map) to key/value pairs. */
function contextPairs(value) {
  if (Array.isArray(value)) {
    return value
      .map((item) => {
        if (Array.isArray(item) && item.length >= 2) {
          return [String(item[0]), String(item[1])];
        }
        const rec = asRecord(item);
        if (rec && typeof rec.key === "string") {
          return [rec.key, String(rec.value ?? "")];
        }
        return null;
      })
      .filter((pair) => pair !== null);
  }
  const rec = asRecord(value);
  if (rec) {
    return Object.entries(rec).map(([key, entry]) => [
      key,
      typeof entry === "string" ? entry : JSON.stringify(entry),
    ]);
  }
  return undefined;
}

/** Map a `git status --porcelain` XY code to the element's status. */
export function normalizeGitStatus(code) {
  const value = String(code ?? "");
  if (value.includes("?")) return "untracked";
  if (value.includes("!")) return "ignored";
  const ch = value.trim()[0] ?? "";
  if (ch === "A" || ch === "C") return "added";
  if (ch === "D") return "deleted";
  if (ch === "R") return "renamed";
  return "modified";
}

/** Accept a route/extension git payload (`{entries}` / `{git}` / array). */
export function gitEntriesFrom(value) {
  const rec = asRecord(value);
  let raw;
  if (Array.isArray(value)) raw = value;
  else if (rec) {
    if (Array.isArray(rec.entries)) raw = rec.entries;
    else if (Array.isArray(rec.git)) raw = rec.git;
  }
  if (!raw) return null;
  const git = [];
  for (const item of raw) {
    const entry = asRecord(item);
    if (!entry) continue;
    const path = typeof entry.path === "string" ? entry.path : undefined;
    if (!path) continue;
    git.push({ path, status: normalizeGitStatus(entry.status) });
  }
  return git;
}

/**
 * Reconstruct per-file old/new text from a unified diff. The runtime returns a
 * single `git diff` string; the Diff/Git panes render `{name, old, new}`.
 */
export function parseUnifiedDiff(text) {
  if (typeof text !== "string" || !text.trim()) return [];
  const files = [];
  let current = null;
  const finalize = () => {
    if (current) {
      files.push({
        name: current.name,
        old: current.old.join("\n"),
        new: current.new.join("\n"),
      });
    }
  };
  for (const line of text.split("\n")) {
    if (line.startsWith("diff --git ")) {
      finalize();
      const match = line.match(/ b\/(.+)$/);
      current = { name: match ? match[1] : line.slice(11), old: [], new: [] };
      continue;
    }
    if (!current) continue;
    if (line.startsWith("@@")) continue;
    if (line.startsWith("--- ") || line.startsWith("+++ ")) continue;
    if (
      /^(index |new file|deleted file|similarity |rename |copy |old mode|new mode)/.test(line)
    ) {
      continue;
    }
    if (line.startsWith("\\ No newline")) continue;
    if (line.startsWith("+")) current.new.push(line.slice(1));
    else if (line.startsWith("-")) current.old.push(line.slice(1));
    else if (line.startsWith(" ")) {
      current.old.push(line.slice(1));
      current.new.push(line.slice(1));
    } else if (line.length > 0) {
      current.old.push(line);
      current.new.push(line);
    }
  }
  finalize();
  return files;
}

/** A context-window reading, or undefined when the value is not one. */
function usageFrom(value) {
  const { used, size } = asRecord(value) ?? {};
  if (!Number.isFinite(used) || !Number.isFinite(size)) return undefined;
  return used < 0 || size <= 0 ? undefined : { used, size };
}

/** Fields the runtime may send as plain strings, in merge order. */
const CONTEXT_STRINGS = ["agent", "status", "backend", "workdir", "base", "branch", "repo"];

/**
 * Copy a session-context payload onto a session.
 *
 * The runtime sends the same payload as `_rig/session_context` updates and as
 * the REST `/v1/sessions/:id/context` body. Fields the payload omits keep their
 * value, and `context` is accepted as a pair array or object map.
 */
export function mergeSessionContext(session, value) {
  const rec = asRecord(value);
  if (!rec) return session;
  const patch = {};
  const pairs = contextPairs(rec.context);
  if (pairs) patch.context = pairs;
  if (Array.isArray(rec.paths)) patch.paths = rec.paths;
  const usage = usageFrom(rec.usage);
  if (usage) patch.usage = usage;
  for (const key of CONTEXT_STRINGS) {
    const next = rec[key];
    if (typeof next === "string") patch[key] = next;
  }
  return Object.keys(patch).length > 0 ? { ...session, ...patch } : session;
}

export function mergeRigUpdate(session, update) {
  const rec = asRecord(update);
  const kind = rec?.sessionUpdate;
  if (kind === "_rig/session_context") {
    return mergeSessionContext(session, rec);
  }
  if (kind === "_rig/git_status") {
    const git = gitEntriesFrom(rec.status ?? rec.git ?? rec);
    // git status is the changed-file subset; it must not clobber the file tree,
    // which the Files pane fetches separately.
    return git ? { ...session, git } : session;
  }
  if (kind === "_rig/file_diff") {
    const diffRec = asRecord(rec.diff) ?? rec;
    const diffs = parseUnifiedDiff(diffRec.diff);
    const untracked = Array.isArray(diffRec.untracked) ? diffRec.untracked : [];
    for (const name of untracked) diffs.push({ name, old: "", new: "" });
    if (diffs.length === 0) return session;
    return { ...session, diffs };
  }
  return session;
}

export function mergeRemote(session, context, git, diff) {
  let next = mergeSessionContext(session, context);
  // `git` is the changed-file subset; the file tree is fetched separately.
  const entries = gitEntriesFrom(git);
  if (entries) next = { ...next, git: entries };

  const diffRec = asRecord(diff);
  const diffs = parseUnifiedDiff(diffRec?.diff);
  // Structured `{files|diffs:[{path,oldText,newText}]}` payloads also accepted.
  const files = Array.isArray(diff)
    ? diff
    : Array.isArray(diffRec?.files)
      ? diffRec.files
      : Array.isArray(diffRec?.diffs)
        ? diffRec.diffs
        : [];
  for (const item of files) {
    const rec = asRecord(item);
    if (!rec) continue;
    const name = [rec.path, rec.name].find((value) => typeof value === "string");
    const oldText = [rec.oldText, rec.old].find((value) => typeof value === "string");
    const newText = [rec.newText, rec.new].find((value) => typeof value === "string");
    if (name && oldText !== undefined && newText !== undefined) {
      diffs.push({ name, old: oldText, new: newText });
    }
  }
  if (diffs.length > 0) next = { ...next, diffs };
  return next;
}
