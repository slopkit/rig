/** Extract YAML frontmatter `description:` from a SKILL.md. */
export function parseSkillDescription(text: string): string {
  const match = text.match(/^description:\s*(.+)$/m);
  return match?.[1]?.trim() ?? "";
}

/** Parse `stack = [ "a" "b" ];` from an agent default.nix. */
export function parseStackFromNix(text: string): string[] {
  const match = text.match(/stack\s*=\s*\[\s*([^\]]*)\]/);
  if (!match) return [];
  const inner = match[1];
  return [...inner.matchAll(/"([^"]+)"/g)].map((m) => m[1]);
}

/** Parse `depends = [ "a" "b" ];` from a layer default.nix. */
export function parseDependsFromNix(text: string): string[] {
  const match = text.match(/depends\s*=\s*\[\s*([^\]]*)\]/);
  if (!match) return [];
  return [...match[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
}

/**
 * Parse portable hooks from a layer default.nix.
 * Expects attrs like:
 *   hooks = [
 *     { id = "tool.before"; command = "echo hi"; }
 *   ];
 */
export function parseHooksFromNix(text: string): { id: string; command: string }[] {
  const block = text.match(/hooks\s*=\s*\[([\s\S]*?)\];/);
  if (!block) return [];
  const hooks: { id: string; command: string }[] = [];
  const re =
    /\{\s*id\s*=\s*"([^"]+)"\s*;\s*command\s*=\s*"([^"]*)"\s*;\s*\}/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(block[1])) !== null) {
    hooks.push({ id: m[1], command: m[2] });
  }
  return hooks;
}

/** Parse `files."path" = { source = ./x; mergeable = true; };` declarations. */
export function parseFilesFromNix(
  text: string,
): { path: string; source: string; mergeable: boolean }[] {
  const out: { path: string; source: string; mergeable: boolean }[] = [];
  const re =
    /files\."([^"]+)"\s*=\s*\{([^}]*)\}/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) !== null) {
    const path = m[1];
    const body = m[2];
    const sourceMatch = body.match(/source\s*=\s*(\.\/[^\s;]+)/);
    const source = sourceMatch?.[1]?.replace(/^\.\//, "") ?? path;
    const mergeable = /mergeable\s*=\s*true/.test(body);
    out.push({ path, source, mergeable });
  }
  return out;
}

/** Parse sandbox network.allow + fs.writeAllow from layer nix. */
export function parseSandboxFromNix(text: string): {
  networkAllow: { domain?: string; ip?: string; cidr?: string }[];
  fsWriteAllow: string[];
} {
  const networkAllow: { domain?: string; ip?: string; cidr?: string }[] = [];
  const fsWriteAllow: string[] = [];

  for (const m of text.matchAll(/\{\s*domain\s*=\s*"([^"]+)"\s*;\s*\}/g)) {
    networkAllow.push({ domain: m[1] });
  }
  for (const m of text.matchAll(/\{\s*ip\s*=\s*"([^"]+)"\s*;\s*\}/g)) {
    networkAllow.push({ ip: m[1] });
  }
  for (const m of text.matchAll(/\{\s*cidr\s*=\s*"([^"]+)"\s*;\s*\}/g)) {
    networkAllow.push({ cidr: m[1] });
  }

  const fsBlock = text.match(/fs\.writeAllow\s*=\s*\[([^\]]*)\]/);
  if (fsBlock) {
    for (const m of fsBlock[1].matchAll(/"([^"]+)"/g)) {
      fsWriteAllow.push(m[1]);
    }
  }

  return { networkAllow, fsWriteAllow };
}

/** Parse `skills = [ { name = ".."; path = ./SKILL.md; } ... ];` */
export function parseSkillsFromNix(
  text: string,
): { name: string; path?: string; repo?: string; skill?: string }[] {
  const block = text.match(/skills\s*=\s*\[([\s\S]*?)\];/);
  if (!block) return [];
  const out: { name: string; path?: string; repo?: string; skill?: string }[] = [];
  const re = /\{\s*([^}]*)\}/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(block[1])) !== null) {
    const body = m[1];
    const name = body.match(/name\s*=\s*"([^"]+)"/)?.[1];
    if (!name) continue;
    const pathRaw = body.match(/path\s*=\s*(\.\/[^\s;]+)/)?.[1];
    const repo = body.match(/repo\s*=\s*"([^"]+)"/)?.[1];
    const skill = body.match(/skill\s*=\s*"([^"]+)"/)?.[1];
    out.push({
      name,
      path: pathRaw?.replace(/^\.\//, ""),
      repo,
      skill,
    });
  }
  return out;
}

/** Parse `mcp.<server> = { command = ".."; args = [..]; ... };` blocks. */
export function parseMcpFromNix(text: string): Record<
  string,
  { command: string; args: string[]; secretsScope?: string; env?: Record<string, string>; description?: string }
> {
  const out: Record<
    string,
    { command: string; args: string[]; secretsScope?: string; env?: Record<string, string>; description?: string }
  > = {};
  const startRe = /mcp\.([A-Za-z0-9_-]+)\s*=\s*\{/g;
  let start: RegExpExecArray | null;
  while ((start = startRe.exec(text)) !== null) {
    const server = start[1];
    const bodyStart = start.index + start[0].length;
    let depth = 1;
    let i = bodyStart;
    for (; i < text.length && depth > 0; i++) {
      const ch = text[i];
      if (ch === "{") depth++;
      else if (ch === "}") depth--;
    }
    if (depth !== 0) continue;
    const body = text.slice(bodyStart, i - 1);
    const command = body.match(/command\s*=\s*"([^"]+)"/)?.[1];
    if (!command) continue;
    const argsBlock = body.match(/args\s*=\s*\[([^\]]*)\]/)?.[1] ?? "";
    const args = [...argsBlock.matchAll(/"([^"]+)"/g)].map((x) => x[1]);
    const secretsScope = body.match(/secretsScope\s*=\s*"([^"]+)"/)?.[1];
    const description = body.match(/description\s*=\s*"([^"]+)"/)?.[1];
    const env: Record<string, string> = {};
    const envMatch = body.match(/env\s*=\s*\{/);
    if (envMatch && envMatch.index !== undefined) {
      const envBodyStart = envMatch.index + envMatch[0].length;
      let ed = 1;
      let j = envBodyStart;
      for (; j < body.length && ed > 0; j++) {
        if (body[j] === "{") ed++;
        else if (body[j] === "}") ed--;
      }
      const envBlock = body.slice(envBodyStart, j - 1);
      for (const em of envBlock.matchAll(/([A-Za-z_][A-Za-z0-9_]*)\s*=\s*"([^"]*)"/g)) {
        env[em[1]] = em[2];
      }
    }
    out[server] = {
      command,
      args,
      secretsScope,
      description,
      env: Object.keys(env).length ? env : undefined,
    };
  }
  return out;
}

/** Parse `secretspec = ./secretspec.toml;` */
export function parseSecretspecFromNix(text: string): string | null {
  const m = text.match(/secretspec\s*=\s*(\.\/[^\s;]+)/);
  return m?.[1]?.replace(/^\.\//, "") ?? null;
}


/** Lines matching MCP / skills / secretspec knobs in a layer default.nix. */
export function highlightLayerNix(text: string): string[] {
  return text
    .split("\n")
    .map((line, i) => ({ line, n: i + 1 }))
    .filter(({ line }) => /mcp\.|skills\s*=|secretspec\s*=|description\s*=/.test(line))
    .map(({ line, n }) => `${n}:${line}`);
}

/** Secret declaration / scope headers from secretspec.toml. */
export function highlightSecrets(text: string): string[] {
  return text
    .split("\n")
    .map((line, i) => ({ line, n: i + 1 }))
    .filter(({ line }) => /^[A-Z][A-Z0-9_]*\s*=/.test(line) || /^\[scopes/.test(line))
    .map(({ line, n }) => `${n}:${line}`);
}
