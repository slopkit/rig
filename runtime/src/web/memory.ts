import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

/** Sum VmRSS of processes whose mount namespace includes `homeDir` as a bind source. */
export function sessionRssBytes(
  homeDir: string,
  procRoot = "/proc",
): number | null {
  let total = 0;
  let found = false;
  let pids: string[];
  try {
    pids = readdirSync(procRoot);
  } catch {
    return null;
  }
  for (const pid of pids) {
    if (!/^\d+$/.test(pid)) continue;
    let mountinfo: string;
    let status: string;
    try {
      mountinfo = readFileSync(join(procRoot, pid, "mountinfo"), "utf8");
      status = readFileSync(join(procRoot, pid, "status"), "utf8");
    } catch {
      continue;
    }
    if (!mountinfoHasHome(mountinfo, homeDir)) continue;
    const rss = parseVmRss(status);
    if (rss === null) continue;
    total += rss;
    found = true;
  }
  return found ? total : null;
}

function mountinfoHasHome(mountinfo: string, homeDir: string): boolean {
  for (const line of mountinfo.split("\n")) {
    if (!line) continue;
    const fields = line.split(" ");
    if (fields[3] === homeDir || fields[4] === homeDir) return true;
  }
  return false;
}

function parseVmRss(status: string): number | null {
  const match = /^VmRSS:\s+(\d+)\s+kB$/m.exec(status);
  if (!match) return null;
  return Number(match[1]) * 1024;
}
