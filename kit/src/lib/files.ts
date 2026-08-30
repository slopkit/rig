export type FileContribution = {
  path: string;
  content: string;
  layer: string;
};

export type MergeFilesOptions = {
  mergeable: string[];
};

export type MergeFilesResult = {
  files: Map<string, string>;
  errors: string[];
};

function isMergeable(path: string, mergeable: string[]): boolean {
  const base = path.split("/").pop() ?? path;
  return mergeable.includes(path) || mergeable.includes(base);
}

function mergeBlock(layer: string, content: string): string {
  const body = content.replace(/\s+$/, "");
  return `<!-- kit:layer:${layer} -->\n${body}\n`;
}

/** Merge file contributions. Mergeable paths concat in order; others conflict unless identical. */
export function mergeFiles(
  contributions: FileContribution[],
  opts: MergeFilesOptions,
): MergeFilesResult {
  const errors: string[] = [];
  const files = new Map<string, string>();
  const owners = new Map<string, string>();
  const mergeBuf = new Map<string, string[]>();

  for (const c of contributions) {
    if (isMergeable(c.path, opts.mergeable)) {
      const parts = mergeBuf.get(c.path) ?? [];
      parts.push(mergeBlock(c.layer, c.content));
      mergeBuf.set(c.path, parts);
      continue;
    }

    const existing = files.get(c.path);
    if (existing === undefined) {
      files.set(c.path, c.content);
      owners.set(c.path, c.layer);
      continue;
    }
    if (existing === c.content) {
      continue;
    }
    errors.push(
      `conflict: ${c.path} differs between layers '${owners.get(c.path)}' and '${c.layer}'`,
    );
  }

  for (const [path, parts] of mergeBuf) {
    files.set(path, parts.join("\n"));
  }

  return { files, errors };
}
