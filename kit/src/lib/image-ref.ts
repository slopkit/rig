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

const HOST = String.raw`[A-Za-z0-9.-]+\.[A-Za-z0-9.-]+`;
const SEG = String.raw`[A-Za-z0-9._-]+`;

/** True for s3://, https://, or `host.tld/…` image destinations (not `local/name`). */
export function isImageRepoRef(raw: string): boolean {
  const trimmed = raw.trim();
  if (/^s3:\/\//i.test(trimmed) || /^https?:\/\//i.test(trimmed)) return true;
  return new RegExp(`^${HOST}/`).test(trimmed);
}

function withHttps(repo: string): string {
  if (repo.startsWith("s3://") || /^https?:\/\//i.test(repo)) return repo.replace(/\/$/, "");
  if (new RegExp(`^${HOST}$`).test(repo) || new RegExp(`^${HOST}/`).test(repo)) {
    return `https://${repo.replace(/\/$/, "")}`;
  }
  throw new Error(`image repo must be s3:// or https:// (got '${repo}')`);
}

/** Parse `s3://…/agents/name@tag`, `https://…/agents/name/tag/`, `host/name:tag`, or `name@tag`. */
export function parseImageRef(
  raw: string,
  fallbackRepo?: string,
  defaultKind: ImageKind = "layer",
): ImageRef {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error("empty image name");

  const normalized = trimmed.replace(/\/$/, "");
  const lastAt = normalized.lastIndexOf("@");
  const atIsTag = lastAt > 0 && !normalized.slice(lastAt).includes("/");
  if (!atIsTag) {
    const slashKind = normalized.match(/\/(agents|layers)\/([^/]+)\/([^/]+)$/);
    if (slashKind) {
      const kind = KIND_SEG[slashKind[1] as keyof typeof KIND_SEG];
      const name = slashKind[2];
      const tag = slashKind[3];
      assertSafeSegment("image name", name);
      assertSafeSegment("tag", tag);
      const repo = withHttps(normalized.slice(0, slashKind.index).replace(/\/$/, ""));
      return { repo, kind, name, tag };
    }
  }

  if (!/^s3:\/\//i.test(trimmed) && !/^https?:\/\//i.test(trimmed)) {
    const hostKind = trimmed.match(
      new RegExp(`^(${HOST})/(agents|layers)/(${SEG})(?::(${SEG}))?$`),
    );
    if (hostKind) {
      const name = hostKind[3];
      const tag = hostKind[4] ?? "latest";
      assertSafeSegment("image name", name);
      assertSafeSegment("tag", tag);
      return {
        repo: `https://${hostKind[1]}`,
        kind: KIND_SEG[hostKind[2] as keyof typeof KIND_SEG],
        name,
        tag,
      };
    }

    const hostName = trimmed.match(new RegExp(`^(${HOST})/(${SEG})(?::(${SEG}))?$`));
    if (hostName) {
      const name = hostName[2];
      const tag = hostName[3] ?? "latest";
      assertSafeSegment("image name", name);
      assertSafeSegment("tag", tag);
      return {
        repo: `https://${hostName[1]}`,
        kind: defaultKind,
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
    const repo = withHttps(body.slice(0, kindMatch.index).replace(/\/$/, ""));
    return { repo, kind, name, tag };
  }

  if (body.includes("/") || body.includes(":")) {
    throw new Error(
      `invalid image '${raw}' — expected s3://bucket[/prefix]/{agents|layers}/name@tag or host/name[:tag]`,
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
  if (/^https?:\/\//i.test(ref.repo)) return websiteUrl(ref);
  const kindDir = ref.kind === "agent" ? "agents" : "layers";
  return `${ref.repo.replace(/\/$/, "")}/${kindDir}/${ref.name}@${ref.tag}`;
}

export function objectPrefix(ref: Pick<ImageRef, "repo" | "kind" | "name" | "tag">): string {
  const { bucketPrefix } = splitS3Repo(ref.repo);
  const kindDir = ref.kind === "agent" ? "agents" : "layers";
  const base = bucketPrefix ? `${bucketPrefix}/` : "";
  return `${base}${kindDir}/${ref.name}/${ref.tag}`;
}

/** Browser URL for the card (`…/agents/name/tag/`). Same string as `formatImageRef` for https repos. */
export function websiteUrl(ref: Pick<ImageRef, "repo" | "kind" | "name" | "tag">): string {
  return publicObjectUrl(ref.repo, `${objectPrefix(ref)}/index.html`).replace(/index\.html$/, "");
}

/** Legacy `@` object key (`agents/name@tag`) so old printed image refs still open in a browser. */
export function imageAliasKey(ref: Pick<ImageRef, "repo" | "kind" | "name" | "tag">): string {
  const { bucketPrefix } = splitS3Repo(ref.repo);
  const kindDir = ref.kind === "agent" ? "agents" : "layers";
  const base = bucketPrefix ? `${bucketPrefix}/` : "";
  return `${base}${kindDir}/${ref.name}@${ref.tag}`;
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
