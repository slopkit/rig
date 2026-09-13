import { describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  assignIncremental,
  cardPullSizes,
  parseNarinfo,
  remainingPullBytes,
  storePathHash,
  walkLocalClosure,
  walkRemoteClosure,
} from "../../src/lib/narinfo.ts";

const GLIBC = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BASH = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const GIT = "cccccccccccccccccccccccccccccccc";
const SSH = "dddddddddddddddddddddddddddddddd";
const HOME = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

function narinfo(opts: {
  hash: string;
  name: string;
  fileSize: number;
  refs?: string[];
}): string {
  const store = `/nix/store/${opts.hash}-${opts.name}`;
  const refs = (opts.refs ?? []).join(" ");
  return [
    `StorePath: ${store}`,
    `URL: nar/${opts.hash}.nar.xz`,
    "Compression: xz",
    `FileSize: ${opts.fileSize}`,
    `NarSize: ${opts.fileSize * 2}`,
    `References: ${refs}`,
    "",
  ].join("\n");
}

function writeCache(dir: string, entries: Parameters<typeof narinfo>[0][]): void {
  mkdirSync(dir, { recursive: true });
  for (const entry of entries) {
    writeFileSync(join(dir, `${entry.hash}.narinfo`), narinfo(entry));
  }
}

describe("parseNarinfo", () => {
  test("reads FileSize and reference hashes", () => {
    const parsed = parseNarinfo(
      narinfo({
        hash: GIT,
        name: "git-root",
        fileSize: 1000,
        refs: [`${GLIBC}-glibc-2.40`, `${GIT}-git-root`],
      }),
    );
    expect(parsed.hash).toBe(GIT);
    expect(parsed.fileSize).toBe(1000);
    expect(parsed.storePath).toBe(`/nix/store/${GIT}-git-root`);
    expect(parsed.references).toEqual([GLIBC, GIT]);
  });
});

describe("walkLocalClosure", () => {
  test("sums unique compressed FileSize for a store path", () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-narinfo-"));
    writeCache(dir, [
      { hash: GLIBC, name: "glibc-2.40", fileSize: 400 },
      {
        hash: GIT,
        name: "kit-layer-git-root",
        fileSize: 100,
        refs: [`${GLIBC}-glibc-2.40`],
      },
    ]);
    const entries = walkLocalClosure(dir, `/nix/store/${GIT}-kit-layer-git-root`);
    expect(entries.map((e) => e.hash).sort()).toEqual([GLIBC, GIT].sort());
    expect(entries.reduce((n, e) => n + e.fileSize, 0)).toBe(500);
    rmSync(dir, { recursive: true, force: true });
  });
});

describe("assignIncremental", () => {
  test("gives shared NARs to the first layer", () => {
    const glibc = {
      hash: GLIBC,
      fileSize: 400,
      references: [] as string[],
      storePath: `/nix/store/${GLIBC}-glibc-2.40`,
    };
    const git = {
      hash: GIT,
      fileSize: 100,
      references: [GLIBC],
      storePath: `/nix/store/${GIT}-git-root`,
    };
    const ssh = {
      hash: SSH,
      fileSize: 50,
      references: [GLIBC, GIT],
      storePath: `/nix/store/${SSH}-git-ssh-root`,
    };
    const sizes = assignIncremental([
      { name: "git", entries: [glibc, git] },
      { name: "git-ssh", entries: [glibc, git, ssh] },
      { name: "root", entries: [glibc, git, ssh] },
    ]);
    expect(sizes).toEqual([
      { name: "git", sizeBytes: 500 },
      { name: "git-ssh", sizeBytes: 50 },
      { name: "root", sizeBytes: 0 },
    ]);
  });
});

describe("cardPullSizes", () => {
  test("agent sizeBytes is unique FileSize of root∪home; home keeps leftover NARs", () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-card-sizes-"));
    writeCache(dir, [
      { hash: GLIBC, name: "glibc-2.40", fileSize: 400 },
      {
        hash: GIT,
        name: "kit-layer-git-root",
        fileSize: 100,
        refs: [`${GLIBC}-glibc-2.40`],
      },
      {
        hash: SSH,
        name: "kit-agent-demo-root",
        fileSize: 50,
        refs: [`${GLIBC}-glibc-2.40`, `${GIT}-kit-layer-git-root`],
      },
      {
        hash: HOME,
        name: "kit-agent-demo",
        fileSize: 25,
        refs: [`${GLIBC}-glibc-2.40`, `${GIT}-kit-layer-git-root`, `${SSH}-kit-agent-demo-root`],
      },
    ]);
    const sizes = cardPullSizes(dir, [
      { name: "git", storePath: `/nix/store/${GIT}-kit-layer-git-root` },
      { name: "root", storePath: `/nix/store/${SSH}-kit-agent-demo-root` },
      { name: "home", storePath: `/nix/store/${HOME}-kit-agent-demo` },
    ]);
    expect(sizes.sizeByName.get("git")).toBe(500);
    expect(sizes.sizeByName.get("root")).toBe(50);
    expect(sizes.homeSizeBytes).toBe(25);
    expect(sizes.sizeBytes).toBe(575);
    rmSync(dir, { recursive: true, force: true });
  });
});

describe("remainingPullBytes", () => {
  test("drops NARs already in the dest store", () => {
    const entries = [
      {
        hash: GLIBC,
        fileSize: 400,
        references: [],
        storePath: `/nix/store/${GLIBC}-glibc-2.40`,
      },
      {
        hash: BASH,
        fileSize: 80,
        references: [GLIBC],
        storePath: `/nix/store/${BASH}-bash-5.3`,
      },
    ];
    const dest = `/data/store/nix/store/${GLIBC}-glibc-2.40`;
    expect(
      remainingPullBytes(entries, "/data/store", (path) => path === dest),
    ).toBe(80);
  });
});

describe("walkRemoteClosure", () => {
  test("follows References over HTTP", async () => {
    const files = new Map([
      [
        `https://cache.test/cache/${GIT}.narinfo`,
        narinfo({
          hash: GIT,
          name: "git-root",
          fileSize: 100,
          refs: [`${GLIBC}-glibc-2.40`],
        }),
      ],
      [
        `https://cache.test/cache/${GLIBC}.narinfo`,
        narinfo({ hash: GLIBC, name: "glibc-2.40", fileSize: 400 }),
      ],
    ]);
    const entries = await walkRemoteClosure(
      "https://cache.test/cache",
      `/nix/store/${GIT}-git-root`,
      async (url) => files.get(url) ?? null,
    );
    expect(entries.reduce((n, e) => n + e.fileSize, 0)).toBe(500);
  });

  test("fetches sibling references in parallel", async () => {
    const left = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    const right = "ffffffffffffffffffffffffffffffff";
    let inflight = 0;
    let maxInflight = 0;
    const files = new Map([
      [
        `https://cache.test/cache/${GIT}.narinfo`,
        narinfo({
          hash: GIT,
          name: "git-root",
          fileSize: 10,
          refs: [`${left}-left`, `${right}-right`],
        }),
      ],
      [
        `https://cache.test/cache/${left}.narinfo`,
        narinfo({ hash: left, name: "left", fileSize: 1 }),
      ],
      [
        `https://cache.test/cache/${right}.narinfo`,
        narinfo({ hash: right, name: "right", fileSize: 1 }),
      ],
    ]);
    await walkRemoteClosure(
      "https://cache.test/cache",
      `/nix/store/${GIT}-git-root`,
      async (url) => {
        inflight++;
        maxInflight = Math.max(maxInflight, inflight);
        await Bun.sleep(20);
        inflight--;
        return files.get(url) ?? null;
      },
    );
    expect(maxInflight).toBeGreaterThan(1);
  });
});

describe("storePathHash", () => {
  test("takes the 32-char hash from a store path", () => {
    expect(storePathHash(`/nix/store/${GIT}-kit-layer-git-root`)).toBe(GIT);
  });
});
