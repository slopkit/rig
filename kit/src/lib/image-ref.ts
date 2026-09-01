import { assertSafeSegment } from "./paths-safe.ts";

export type ImageKind = "agent" | "layer";

export type ImageRef = {
  /** Repository base: `s3://bucket[/prefix]` or `https://host[/prefix]` (no trailing slash). */
  repo: string;
  kind: ImageKind;
  name: string;
  tag: string;
};

const KIND_SEG = { agents: "agent", layers: "layer" } as const;

/** Parse `s3://…/agents/name@tag`, `https://…/layers/name@tag`, `host/name:tag`, or `name@tag`. */
export function parseImageRef(raw: string, fallbackRepo?: string): ImageRef {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error("empty image name");

  if (!/^s3:\/\//i.test(trimmed) && !/^https?:\/\//i.test(trimmed)) {
    const hostLayer = trimmed.match(
      /^([A-Za-z0-9.-]+\.[A-Za-z0-9.-]+)\/([A-Za-z0-9._-]+)(?::([A-Za-z0-9._-]+))?$/,
    );
    if (hostLayer) {
      const name = hostLayer[2];
      const tag = hostLayer[3] ?? "latest";
      assertSafeSegment("image name", name);
      assertSafeSegment("tag", tag);
      return {
        repo: `https://${hostLayer[1]}`,
        kind: "layer",
        name,
        tag,
      };
    }
  }

  const at = trimmed.lastIndexOf("@");
  let body = trimmed;
  let tag = "latest";
  if (at > 0) {
    body = trimmed.slice(0, at);
    tag = trimmed.slice(at + 1) || "latest";
  }
  assertSafeSegment("tag", tag);

  const kindMatch = body.match(/\/(agents|layers)\/([^/]+)$/);
  if (kindMatch) {
    const kind = KIND_SEG[kindMatch[1] as keyof typeof KIND_SEG];
    const name = kindMatch[2];
    assertSafeSegment("image name", name);
    const repo = body.slice(0, kindMatch.index).replace(/\/$/, "");
    if (!repo.startsWith("s3://") && !/^https?:\/\//i.test(repo)) {
      throw new Error(`image repo must be s3:// or https:// (got '${repo}')`);
    }
    return { repo, kind, name, tag };
  }

  if (body.includes("/") || body.includes(":")) {
    throw new Error(
      `invalid image '${raw}' — expected s3://bucket[/prefix]/{agents|layers}/name@tag`,
    );
  }
  assertSafeSegment("image name", body);
  if (!fallbackRepo) {
    throw new Error(
      `image '${raw}' has no repository URL — pass s3://…/{agents|layers}/${body}@${tag} or configure repositories in $XDG_CONFIG_HOME/kit/config.toml`,
    );
  }
  return { repo: fallbackRepo.replace(/\/$/, ""), kind: "agent", name: body, tag };
}

export function formatImageRef(ref: ImageRef): string {
  const kindDir = ref.kind === "agent" ? "agents" : "layers";
  return `${ref.repo.replace(/\/$/, "")}/${kindDir}/${ref.name}@${ref.tag}`;
}

export function objectPrefix(ref: Pick<ImageRef, "repo" | "kind" | "name" | "tag">): string {
  const { bucketPrefix } = splitS3Repo(ref.repo);
  const kindDir = ref.kind === "agent" ? "agents" : "layers";
  const base = bucketPrefix ? `${bucketPrefix}/` : "";
  return `${base}${kindDir}/${ref.name}/${ref.tag}`;
}

export function catalogKey(repo: string): string {
  const { bucketPrefix } = splitS3Repo(repo);
  return bucketPrefix ? `${bucketPrefix}/catalog.json` : "catalog.json";
}

export function repoIndexKey(repo: string): string {
  const { bucketPrefix } = splitS3Repo(repo);
  return bucketPrefix ? `${bucketPrefix}/index.html` : "index.html";
}

export function splitS3Repo(repo: string): { bucket: string; bucketPrefix: string; endpointHint?: string } {
  if (repo.startsWith("s3://")) {
    const rest = repo.slice("s3://".length);
    const slash = rest.indexOf("/");
    if (slash === -1) return { bucket: rest, bucketPrefix: "" };
    return { bucket: rest.slice(0, slash), bucketPrefix: rest.slice(slash + 1).replace(/\/$/, "") };
  }
  const url = new URL(repo);
  const host = url.hostname;
  const path = url.pathname.replace(/^\//, "").replace(/\/$/, "");
  const virtual = host.match(/^(.+)\.s3([.-][a-z0-9-]+)?\.amazonaws\.com$/i);
  if (virtual) {
    return { bucket: virtual[1], bucketPrefix: path, endpointHint: `https://${host}` };
  }
  const first = path.split("/")[0] ?? "";
  const rest = path.split("/").slice(1).join("/");
  return { bucket: first || host, bucketPrefix: rest, endpointHint: `${url.protocol}//${host}` };
}

/** Anonymous HTTPS URL for a key (public-read objects). */
export function publicObjectUrl(repo: string, key: string): string {
  if (/^https?:\/\//i.test(repo)) {
    const base = repo.replace(/\/$/, "");
    const { bucketPrefix } = splitS3Repo(repo);
    const rel = bucketPrefix && key.startsWith(`${bucketPrefix}/`)
      ? key.slice(bucketPrefix.length + 1)
      : key;
    return `${base}/${rel}`;
  }
  const { bucket, endpointHint } = splitS3Repo(repo);
  if (endpointHint && !endpointHint.includes("amazonaws.com")) {
    return `${endpointHint.replace(/\/$/, "")}/${bucket}/${key}`;
  }
  return `https://${bucket}.s3.amazonaws.com/${key}`;
}
