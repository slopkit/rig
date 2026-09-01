import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

export function avatarFile(root: string, name: string): { bytes: Uint8Array; type: string; file: string } {
  const png = join(root, "assets", "avatars", `avatar-${name}.png`);
  if (existsSync(png)) {
    return { bytes: readFileSync(png), type: "image/png", file: "avatar.png" };
  }
  return { bytes: svgAvatar(name), type: "image/svg+xml", file: "avatar.svg" };
}

/** Deterministic geometric avatar when no generated PNG exists. */
export function svgAvatar(name: string): Uint8Array {
  let h = 0;
  for (let i = 0; i < name.length; i++) h = Math.imul(h, 31) + name.charCodeAt(i);
  const hue = Math.abs(h) % 360;
  const svg = `<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
  <rect width="128" height="128" fill="#11100c"/>
  <circle cx="64" cy="64" r="40" fill="hsl(${hue} 42% 42%)"/>
  <rect x="28" y="54" width="72" height="20" rx="6" fill="hsl(${(hue + 40) % 360} 50% 62%)"/>
</svg>`;
  return new TextEncoder().encode(svg);
}
