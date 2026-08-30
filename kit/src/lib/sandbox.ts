export type NetworkAllow =
  | { domain: string; ip?: undefined; cidr?: undefined }
  | { ip: string; domain?: undefined; cidr?: undefined }
  | { cidr: string; domain?: undefined; ip?: undefined };

export type NetworkDeny = NetworkAllow;

export type SandboxPolicy = {
  networkAllow: NetworkAllow[];
  networkDeny: NetworkDeny[];
  fsWriteAllow: string[];
  fsWriteDeny: string[];
};

export function emptySandbox(): SandboxPolicy {
  return {
    networkAllow: [],
    networkDeny: [],
    fsWriteAllow: [],
    fsWriteDeny: [],
  };
}

function netKey(n: NetworkAllow | NetworkDeny): string {
  if ("domain" in n && n.domain) return `domain:${n.domain}`;
  if ("ip" in n && n.ip) return `ip:${n.ip}`;
  if ("cidr" in n && n.cidr) return `cidr:${n.cidr}`;
  return JSON.stringify(n);
}

/** Validate a network selector; throws on malformed entries. */
export function validateNetworkSelector(
  n: { domain?: string; ip?: string; cidr?: string },
  kind: "allow" | "deny",
): NetworkAllow {
  const keys = [n.domain, n.ip, n.cidr].filter((x) => x !== undefined && x !== "");
  if (keys.length !== 1) {
    throw new Error(
      `malformed sandbox network.${kind}: need exactly one of domain, ip, cidr (got ${JSON.stringify(n)})`,
    );
  }
  if (n.domain !== undefined) {
    const d = n.domain.trim();
    if (!d || /\s/.test(d)) {
      throw new Error(`malformed sandbox network.${kind} domain: '${n.domain}'`);
    }
    return { domain: d };
  }
  if (n.ip !== undefined) {
    const ip = n.ip.trim();
    if (!/^\d{1,3}(\.\d{1,3}){3}$/.test(ip) && !ip.includes(":")) {
      throw new Error(`malformed sandbox network.${kind} ip: '${n.ip}'`);
    }
    return { ip };
  }
  const cidr = (n.cidr ?? "").trim();
  if (!cidr.includes("/")) {
    throw new Error(`malformed sandbox network.${kind} cidr (expected prefix/len): '${n.cidr}'`);
  }
  return { cidr };
}

export function validateFsPath(path: string, kind: "writeAllow" | "writeDeny"): string {
  const p = path.trim();
  if (!p) throw new Error(`malformed sandbox fs.${kind}: empty path`);
  if (p.includes("\0")) throw new Error(`malformed sandbox fs.${kind}: NUL in path`);
  return p;
}

/**
 * Merge sandbox policies in stack order.
 * Allows: union (later may widen).
 * Denies: later stack entries win on the same selector.
 * Effective allows exclude selectors present in the final deny set.
 */
export function mergeSandbox(policies: SandboxPolicy[]): SandboxPolicy {
  const allowNet = new Map<string, NetworkAllow>();
  const denyNet = new Map<string, NetworkDeny>();
  const allowFs = new Set<string>();
  const denyFs = new Map<string, true>(); // later wins via re-set; also clear allow on deny

  // Track last disposition per selector: allow | deny
  const netDisposition = new Map<string, "allow" | "deny">();
  const fsDisposition = new Map<string, "allow" | "deny">();

  for (const p of policies) {
    for (const n of p.networkAllow) {
      const k = netKey(n);
      allowNet.set(k, n);
      denyNet.delete(k);
      netDisposition.set(k, "allow");
    }
    for (const n of p.networkDeny) {
      const k = netKey(n);
      denyNet.set(k, n);
      allowNet.delete(k);
      netDisposition.set(k, "deny");
    }
    for (const path of p.fsWriteAllow) {
      allowFs.add(path);
      denyFs.delete(path);
      fsDisposition.set(path, "allow");
    }
    for (const path of p.fsWriteDeny) {
      denyFs.set(path, true);
      allowFs.delete(path);
      fsDisposition.set(path, "deny");
    }
  }

  void netDisposition;
  void fsDisposition;

  return {
    networkAllow: [...allowNet.values()],
    networkDeny: [...denyNet.values()],
    fsWriteAllow: [...allowFs],
    fsWriteDeny: [...denyFs.keys()],
  };
}
