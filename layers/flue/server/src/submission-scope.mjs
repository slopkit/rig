// Scope Flue's submission recovery to this session's own agent instances.
//
// Flue's Node coordinator assumes one process hosts every agent and owns the
// whole database: each reconciliation pass lists every unready, runnable,
// running, expired and pending-settlement submission in the table. A Rig
// session runs one `flue-agent-server` per agent instance, and sessions share
// one persistence adapter (Agency's Postgres). Unscoped, every session sees
// every other session's orphaned turns: a server whose agent differs logs
// `agent_unavailable` on each pass, and a server with the same agent but a
// different instance replays that turn in its own process and workdir.
//
// The scope is the set of instance ids this process has served. The runtime
// sends `conversationId` on every work request, a replay after a restart
// included, so an interrupted turn becomes recoverable here as soon as its
// session is contacted again, and never by a stranger.

const SESSION_KEY_PREFIX = "agent-session:";

/**
 * The instances this process owns. `agentNames` are the Flue identities the
 * server registered; `claim` records an instance id when a request names it.
 */
export function createSubmissionScope(agentNames) {
  const agents = new Set(agentNames);
  const instances = new Set();
  return {
    claim(instanceId) {
      if (typeof instanceId === "string" && instanceId) instances.add(instanceId);
    },
    owns(agentName, instanceId) {
      return agents.has(agentName) && instances.has(instanceId);
    },
  };
}

/** The `[agent, instance]` a Flue session storage key names, or undefined. */
export function parseSessionKey(sessionKey) {
  if (typeof sessionKey !== "string" || !sessionKey.startsWith(SESSION_KEY_PREFIX)) {
    return undefined;
  }
  try {
    const parts = JSON.parse(sessionKey.slice(SESSION_KEY_PREFIX.length));
    return Array.isArray(parts) && typeof parts[0] === "string" && typeof parts[1] === "string"
      ? [parts[0], parts[1]]
      : undefined;
  } catch {
    return undefined;
  }
}

function ownsSubmission(scope, submission) {
  const input = submission?.input;
  return Boolean(input) && scope.owns(input.agent, input.id);
}

function ownsSettlement(scope, settlement) {
  const parsed = parseSessionKey(settlement?.sessionKey);
  return Boolean(parsed) && scope.owns(parsed[0], parsed[1]);
}

const SUBMISSION_LISTINGS = [
  "listUnreadySubmissions",
  "listRunnableSubmissions",
  "listRunningSubmissions",
  "listExpiredSubmissions",
];

/**
 * Wrap a submission store so every table-wide listing returns only owned
 * rows. Point reads and writes by id stay as they are: the coordinator only
 * reaches those for submissions it admitted or listed.
 */
export function scopeSubmissionStore(store, scope) {
  return new Proxy(store, {
    get(target, property) {
      const value = Reflect.get(target, property, target);
      if (typeof value !== "function") return value;
      if (SUBMISSION_LISTINGS.includes(property)) {
        return async (...args) =>
          (await value.apply(target, args)).filter((submission) =>
            ownsSubmission(scope, submission),
          );
      }
      if (property === "listPendingSubmissionSettlements") {
        return async (...args) =>
          (await value.apply(target, args)).filter((settlement) =>
            ownsSettlement(scope, settlement),
          );
      }
      return value.bind(target);
    },
  });
}

/** A persistence adapter whose submission store is scoped. */
export function scopeAdapter(adapter, scope) {
  return {
    ...(adapter.migrate ? { migrate: () => adapter.migrate() } : {}),
    ...(adapter.close ? { close: () => adapter.close() } : {}),
    async connect() {
      const stores = await adapter.connect();
      return {
        ...stores,
        submissionStore: scopeSubmissionStore(stores.submissionStore, scope),
        conversationStreamStore: stores.conversationStreamStore,
        attachmentStore: stores.attachmentStore,
      };
    },
  };
}
