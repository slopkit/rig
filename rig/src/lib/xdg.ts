import { homedir } from "node:os";
import { join } from "node:path";
import { envFirst } from "./env.ts";

/** XDG config dir for rig (`$XDG_CONFIG_HOME/rig` or `~/.config/rig`). */
export function defaultConfigDir(): string {
  const override = envFirst("RIG_CONFIG_DIR", "KIT_CONFIG_DIR");
  if (override) return override;
  const xdg = process.env.XDG_CONFIG_HOME;
  const base = xdg && xdg.length > 0 ? xdg : join(homedir(), ".config");
  return join(base, "rig");
}

/** Dev TLS certs for the local runtime (`$XDG_CONFIG_HOME/rig/certs`). */
export function defaultCertDir(): string {
  return join(defaultConfigDir(), "certs");
}
