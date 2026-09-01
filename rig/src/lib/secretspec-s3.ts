import { existsSync } from "node:fs";
import { join } from "node:path";
import { SecretSpec } from "secretspec";
import type { S3Credentials } from "./s3-repo.ts";

function secretValue(
  secrets: Record<string, { get(): string | null }>,
  name: string,
): string | undefined {
  const raw = secrets[name]?.get();
  return raw && raw.length > 0 ? raw : undefined;
}

/** S3 push credentials from the secretspec SDK (`scopes.s3`). Never reads process.env. */
export async function loadS3Credentials(root: string): Promise<S3Credentials> {
  const dotenv = join(root, ".env");
  const resolved = await SecretSpec.builder()
    .withPath(join(root, "secretspec.toml"))
    .withScope("s3")
    .withProfile("default")
    .withProvider(existsSync(dotenv) ? `dotenv://${dotenv}` : "keyring")
    .withReason("rig publish NAR to S3")
    .loadAsync();

  try {
    const accessKeyId = secretValue(resolved.secrets, "AWS_ACCESS_KEY_ID");
    const secretAccessKey = secretValue(resolved.secrets, "AWS_SECRET_ACCESS_KEY");
    if (!accessKeyId || !secretAccessKey) {
      throw new Error(
        "secretspec scope s3 is missing AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY",
      );
    }
    return {
      accessKeyId,
      secretAccessKey,
      sessionToken: secretValue(resolved.secrets, "AWS_SESSION_TOKEN"),
      region: secretValue(resolved.secrets, "AWS_REGION") ??
        secretValue(resolved.secrets, "AWS_DEFAULT_REGION") ??
        "us-east-1",
      endpoint: secretValue(resolved.secrets, "AWS_ENDPOINT_URL"),
    };
  } finally {
    resolved.dispose();
  }
}
