import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { avatarFile } from "./avatar.ts";
import { emptyCatalog, fakePulls, upsertCatalogEntry, type ArtifactCard, type RepoCatalog } from "./card.ts";
import { buildAgentCard, buildLayerCard, layerRef } from "./card-build.ts";
import { renderArtifactCard, renderRepoHome } from "./card-html.ts";
import { evalAgent, evalCatalog } from "./nix-eval.ts";
import { sha256Nar } from "./nar-cache.ts";

export async function generateLocalCards(
  root: string,
  outDir: string,
  repo = "s3://kit-local/preview",
  tag = "latest",
): Promise<{ outDir: string; catalog: RepoCatalog }> {
  const nixCatalog = await evalCatalog(root);
  const catalog = emptyCatalog(repo);
  mkdirSync(outDir, { recursive: true });

  for (const name of Object.keys(nixCatalog.layers).sort()) {
    const layer = nixCatalog.layers[name];
    const narHash = sha256Nar(new TextEncoder().encode(`layer:${name}:${tag}`));
    const card = buildLayerCard({
      root,
      repo,
      layer,
      tag,
      narHash,
      sizeBytes: 256 * 1024,
      versions: [{ tag, publishedAt: new Date().toISOString(), sizeBytes: 256 * 1024, pulls: fakePulls(name, tag) }],
    });
    card.avatarUrl = avatarFile(root, name).file;
    for (const dep of card.layers) {
      dep.cardUrl = `../../../layers/${dep.name}/${tag}/`;
    }
    writeArtifact(outDir, "layers", name, tag, card, root);
    upsertCatalogEntry(catalog, {
      kind: "layer",
      name,
      latest: tag,
      description: layer.description,
      image: card.image,
      avatarUrl: `layers/${name}/${tag}/${avatarFile(root, name).file}`,
      sizeBytes: card.sizeBytes,
      pulls: card.pulls,
      versions: card.versions,
    });
  }

  for (const name of Object.keys(nixCatalog.agents).sort()) {
    const agent = await evalAgent(root, name);
    const layerRefs = agent.stack.map((layerName) => {
      const hash = sha256Nar(new TextEncoder().encode(`layer:${layerName}:${tag}`));
      return layerRef(repo, layerName, tag, hash);
    });
    const narHash = sha256Nar(new TextEncoder().encode(`agent:${name}:${tag}`));
    const card = buildAgentCard({
      root,
      repo,
      agent,
      catalog: nixCatalog,
      tag,
      narHash,
      sizeBytes: 12 * 1024 * 1024,
      layerRefs,
      versions: [{ tag, publishedAt: new Date().toISOString(), sizeBytes: 12 * 1024 * 1024, pulls: fakePulls(name, tag) }],
    });
    card.avatarUrl = avatarFile(root, name).file;
    for (const dep of card.layers) {
      dep.cardUrl = `../../../layers/${dep.name}/${tag}/`;
    }
    writeArtifact(outDir, "agents", name, tag, card, root);
    upsertCatalogEntry(catalog, {
      kind: "agent",
      name,
      latest: tag,
      description: agent.description,
      image: card.image,
      avatarUrl: `agents/${name}/${tag}/${avatarFile(root, name).file}`,
      sizeBytes: card.sizeBytes,
      pulls: card.pulls,
      versions: card.versions,
    });
  }

  writeFileSync(join(outDir, "catalog.json"), JSON.stringify(catalog, null, 2));
  writeFileSync(join(outDir, "index.html"), renderRepoHome(catalog));
  const repoAvatar = avatarFile(root, "repo");
  writeFileSync(join(outDir, repoAvatar.file), repoAvatar.bytes);
  return { outDir, catalog };
}

function writeArtifact(
  outDir: string,
  kindDir: string,
  name: string,
  tag: string,
  card: ArtifactCard,
  root: string,
): void {
  const dir = join(outDir, kindDir, name, tag);
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "card.json"), JSON.stringify(card, null, 2));
  writeFileSync(join(dir, "index.html"), renderArtifactCard(card));
  const avatar = avatarFile(root, name);
  writeFileSync(join(dir, avatar.file), avatar.bytes);
}
