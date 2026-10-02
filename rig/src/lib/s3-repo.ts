/**
 * S3 repository I/O via Bun.S3Client.
 * Push uses secretspec-resolved credentials. Anonymous pull is public HTTPS GET.
 */
import { S3Client } from "bun";
import { catalogKey, publicObjectUrl, splitS3Repo } from "./image-ref.ts";
import { narHashToFileStem } from "./nar-cache.ts";

export type S3Credentials = {
  accessKeyId: string;
  secretAccessKey: string;
  sessionToken?: string;
  region?: string;
  endpoint?: string;
};

export function s3ClientForRepo(repo: string, creds: S3Credentials): S3Client {
  const { bucket, endpointHint } = splitS3Repo(repo);
  return new S3Client({
    accessKeyId: creds.accessKeyId,
    secretAccessKey: creds.secretAccessKey,
    sessionToken: creds.sessionToken,
    bucket,
    region: creds.region ?? "us-east-1",
    endpoint: creds.endpoint ?? endpointHint,
    acl: "public-read",
  });
}

export async function s3Write(
  client: S3Client,
  key: string,
  data: string | Uint8Array | Blob,
  type: string,
): Promise<void> {
  await client.write(key, data, { type, acl: "public-read" });
}

export async function s3Delete(client: S3Client, key: string): Promise<void> {
  await client.delete(key);
}

export async function s3ReadText(client: S3Client, key: string): Promise<string | null> {
  const file = client.file(key);
  if (!(await file.exists())) return null;
  return file.text();
}

export async function s3Exists(client: S3Client, key: string): Promise<boolean> {
  return client.file(key).exists();
}

/** Anonymous GET of a public object. No credentials. */
export async function fetchPublicText(url: string): Promise<string | null> {
  const res = await fetch(url, { redirect: "follow" });
  if (res.status === 404) return null;
  if (!res.ok) {
    throw new Error(`anonymous GET ${url} failed: ${res.status} ${res.statusText}`);
  }
  return res.text();
}

export async function fetchPublicBytes(url: string): Promise<Uint8Array | null> {
  const res = await fetch(url, { redirect: "follow" });
  if (res.status === 404) return null;
  if (!res.ok) {
    throw new Error(`anonymous GET ${url} failed: ${res.status} ${res.statusText}`);
  }
  return new Uint8Array(await res.arrayBuffer());
}

export async function fetchPublicCatalog(repo: string): Promise<string | null> {
  return fetchPublicText(publicObjectUrl(repo, catalogKey(repo)));
}

/** Content-addressed NAR key — shared by every image that embeds this hash. */
export function narObjectKey(repo: string, narHash: string): string {
  const { bucketPrefix } = splitS3Repo(repo);
  const stem = narHashToFileStem(narHash);
  return bucketPrefix ? `${bucketPrefix}/nars/${stem}.nar` : `nars/${stem}.nar`;
}
