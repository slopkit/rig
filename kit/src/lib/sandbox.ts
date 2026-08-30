export type NetworkAllow =
  | { domain: string; ip?: undefined; cidr?: undefined }
  | { ip: string; domain?: undefined; cidr?: undefined }
  | { cidr: string; domain?: undefined; ip?: undefined };

export type SandboxPolicy = {
  networkAllow: NetworkAllow[];
  fsWriteAllow: string[];
};

export function emptySandbox(): SandboxPolicy {
  return { networkAllow: [], fsWriteAllow: [] };
}

function netKey(n: NetworkAllow): string {
  if ("domain" in n && n.domain) return `domain:${n.domain}`;
  if ("ip" in n && n.ip) return `ip:${n.ip}`;
  if ("cidr" in n && n.cidr) return `cidr:${n.cidr}`;
  return JSON.stringify(n);
}

/** Union allow lists — later layers may widen. */
export function mergeSandbox(policies: SandboxPolicy[]): SandboxPolicy {
  const net = new Map<string, NetworkAllow>();
  const fs = new Set<string>();
  for (const p of policies) {
    for (const n of p.networkAllow) net.set(netKey(n), n);
    for (const path of p.fsWriteAllow) fs.add(path);
  }
  return {
    networkAllow: [...net.values()],
    fsWriteAllow: [...fs],
  };
}
