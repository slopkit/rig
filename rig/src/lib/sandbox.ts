/** Types for sandbox.json produced by Nix materialize (read-only on the kit side). */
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
