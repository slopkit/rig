import type { SessionRecord } from "../backends/types.ts";
import {
  isSessionImageRef,
  parseImageRef,
  websiteUrl,
} from "../../../rig/src/lib/image-ref.ts";
import { svgAvatar } from "../../../rig/src/lib/avatar.ts";
import { directorySizeBytes, formatSize } from "../web/fs-size.ts";
import { sessionRssBytes } from "../web/memory.ts";
import { renderSummaryPage, renderSessionDetailPage, type TokenState } from "../web/page.ts";
import type { StartAgentOption } from "../web/start-agents.ts";
import { formatUptime } from "../web/uptime.ts";

export function liveSessions(sessions: SessionRecord[]): SessionRecord[] {
  return sessions.filter(
    (session) =>
      session.status === "running" ||
      session.status === "idle" ||
      session.status === "creating",
  );
}

export function summaryPageHtml(
  sessions: SessionRecord[],
  opts: {
    procRoot?: string;
    tokenState?: TokenState;
    startAgents?: StartAgentOption[];
  } = {},
): string {
  const procRoot = opts.procRoot ?? "/proc";
  const tokenState = opts.tokenState ?? "missing";
  return renderSummaryPage(
    liveSessions(sessions).map((session) => {
      const home = session.fs ? directorySizeBytes(session.fs.homeDir) : null;
      const root = session.fs
        ? directorySizeBytes(session.fs.rootStorePath)
        : null;
      const rss = session.fs
        ? sessionRssBytes(session.fs.homeDir, procRoot)
        : null;
      return {
        name: session.name ?? session.id,
        status: session.status,
        progress: session.progress,
        avatarSrc: avatarSrc(session),
        imageHtml: imageLink(session.agent),
        uptime: formatUptime(session.createdAt),
        home: home === null ? "—" : formatSize(home),
        root: root === null ? "—" : formatSize(root),
        memory: rss === null ? "—" : formatSize(rss),
        canStop: session.status === "running" || session.status === "idle",
        stopEnabled: tokenState === "valid",
      };
    }),
    tokenState,
    opts.startAgents ?? [],
  );
}

export function sessionDetailPageHtml(
  session: SessionRecord,
  opts: { tokenState?: TokenState } = {},
): string {
  const tokenState = opts.tokenState ?? "missing";
  const name = session.name ?? session.id;
  return renderSessionDetailPage({
    name,
    id: session.id,
    status: session.status,
    agent: session.agent,
    avatarSrc: avatarSrc(session),
    imageHtml: imageLink(session.agent),
    uptime: formatUptime(session.createdAt),
    logsWsPath: `/v1/sessions/${encodeURIComponent(session.id)}/logs/ws`,
    tokenState,
    progress: session.progress,
    canPrompt:
      tokenState === "valid" &&
      (session.status === "running" || session.status === "idle"),
  });
}

function imageLink(agent: string): string {
  const label = escapeHtml(agent);
  if (!isSessionImageRef(agent)) return label;
  try {
    const url = websiteUrl(parseImageRef(agent, undefined, "agent"));
    const href = escapeHtml(url);
    return `<a href="${href}">${href}</a>`;
  } catch {
    return label;
  }
}

function avatarSrc(session: { agent: string; avatarUrl?: string }): string {
  const spec = (session.avatarUrl ?? "").trim();
  if (/^https?:\/\//i.test(spec) || spec.startsWith("/")) return spec;
  if (isSessionImageRef(session.agent)) {
    try {
      return `${websiteUrl(parseImageRef(session.agent, undefined, "agent"))}/avatar.svg`;
    } catch {
      // fall through to a generated avatar
    }
  }
  return `/avatars/${encodeURIComponent(localAgentName(session.agent))}.svg`;
}

function localAgentName(agent: string): string {
  const at = agent.lastIndexOf("@");
  if (at > 0 && !agent.includes("/")) return agent.slice(0, at);
  return agent;
}

const AVATAR_NAME = /^[A-Za-z0-9._-]+$/;

export function generatedAvatar(name: string): {
  body: Uint8Array;
  type: string;
} | null {
  if (!AVATAR_NAME.test(name)) return null;
  return { body: svgAvatar(name), type: "image/svg+xml" };
}

function escapeHtml(value: string): string {
  return Bun.escapeHTML(value);
}
