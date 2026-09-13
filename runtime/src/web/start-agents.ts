import { openRigDb } from "../../../rig/src/lib/local-images.ts";
import {
  isSessionImageRef,
  parseImageRef,
  websiteUrl,
} from "../../../rig/src/lib/image-ref.ts";
import { kitDataDir } from "../session-fs.ts";

export type PulledAgentRecord = {
  name: string;
  tag: string;
  image: string;
  pulledAt: string;
  avatarUrl?: string;
};

export type StartAgentOption = {
  name: string;
  tag: string;
  image: string;
  avatarSrc: string;
};

export function agentAvatarSrc(agent: {
  name: string;
  image: string;
  avatarUrl?: string;
}): string {
  const spec = (agent.avatarUrl ?? "").trim();
  if (/^https?:\/\//i.test(spec) || spec.startsWith("/")) return spec;
  if (isSessionImageRef(agent.image)) {
    try {
      return `${websiteUrl(parseImageRef(agent.image, undefined, "agent"))}/avatar.svg`;
    } catch {
      // fall through
    }
  }
  return `/avatars/${encodeURIComponent(agent.name)}.svg`;
}

export function latestPulledAgentOptions(
  agents: PulledAgentRecord[],
): StartAgentOption[] {
  const byName = new Map<string, PulledAgentRecord[]>();
  for (const agent of agents) {
    const list = byName.get(agent.name) ?? [];
    list.push(agent);
    byName.set(agent.name, list);
  }
  const picked = [...byName.values()].map((versions) => {
    const latest = versions.find((version) => version.tag === "latest");
    if (latest) return latest;
    return versions
      .slice()
      .sort((a, b) => b.pulledAt.localeCompare(a.pulledAt))[0]!;
  });
  picked.sort((a, b) => a.name.localeCompare(b.name));
  return picked.map((agent) => ({
    name: agent.name,
    tag: agent.tag,
    image: agent.image,
    avatarSrc: agentAvatarSrc(agent),
  }));
}

export function listStartAgents(dataDir = kitDataDir()): StartAgentOption[] {
  const db = openRigDb(dataDir);
  const rows = db
    .query(
      `SELECT name, tag, image, card_json, pulled_at FROM images WHERE kind = 'agent'`,
    )
    .all() as {
    name: string;
    tag: string;
    image: string;
    card_json: string;
    pulled_at: string;
  }[];
  return latestPulledAgentOptions(
    rows.map((row) => {
      let avatarUrl: string | undefined;
      try {
        const card = JSON.parse(row.card_json) as { avatarUrl?: unknown };
        if (typeof card.avatarUrl === "string") avatarUrl = card.avatarUrl;
      } catch {
        /* card_json is ours */
      }
      return {
        name: row.name,
        tag: row.tag,
        image: row.image,
        pulledAt: row.pulled_at,
        avatarUrl,
      };
    }),
  );
}

export function agentInitials(name: string): string {
  const letters = name.replace(/[^A-Za-z0-9]/g, "");
  return (letters.slice(0, 2) || name.slice(0, 2) || "?").toUpperCase();
}
