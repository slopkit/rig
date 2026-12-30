// Node module customization hooks for Flue agent modules.
//
// Two capabilities `@flue/vite` normally provides, on bare Node:
//
//   1. TypeScript sources. Node refuses to strip types under `node_modules`
//      (`ERR_UNSUPPORTED_NODE_MODULES_TYPE_STRIPPING`), and agent packages
//      live at `/lib/node_modules/...`, so `.ts` is stripped here with amaro
//      (the same stripper Node bundles).
//   2. Markdown imports. `SKILL.md` becomes a packaged skill reference; any
//      other `.md` import becomes its text.
//
// Bare specifiers that an agent package cannot resolve on its own are retried
// from the agent module roots (`/lib/node_modules` by default). Agent packages
// are separate Nix store paths, so `@slopkit/agency` cannot see the flue
// layer's `@flue/*` through its own `node_modules` chain.
import { readFileSync } from "node:fs";
import { basename } from "node:path";
import { fileURLToPath } from "node:url";
import { transformSync } from "amaro";

const TYPESCRIPT_PATTERN = /\.m?ts$/;
const MISSING_MODULE_CODES = new Set([
  "ERR_MODULE_NOT_FOUND",
  "ERR_PACKAGE_PATH_NOT_EXPORTED",
  "ERR_PACKAGE_IMPORT_NOT_DEFINED",
]);

/**
 * Synchronous hooks for `module.registerHooks()`.
 *
 * @param {{ supportModuleUrl: string, fallbackParentUrls: string[] }} options
 */
export function createHooks({ supportModuleUrl, fallbackParentUrls }) {
  function resolve(specifier, context, nextResolve) {
    if (isMarkdown(specifier) && isRelativeOrAbsolute(specifier)) {
      return {
        url: new URL(withoutQuery(specifier), context.parentURL).href,
        format: "module",
        shortCircuit: true,
      };
    }
    try {
      const resolved = nextResolve(specifier, context);
      return isMarkdown(resolved.url)
        ? { ...resolved, format: "module" }
        : resolved;
    } catch (error) {
      if (!isBare(specifier) || !MISSING_MODULE_CODES.has(error?.code)) throw error;
      for (const parentURL of fallbackParentUrls) {
        if (parentURL === context.parentURL) continue;
        try {
          return nextResolve(specifier, { ...context, parentURL });
        } catch {
          // Try the next root; report the original failure when none resolve.
        }
      }
      throw error;
    }
  }

  function load(url, context, nextLoad) {
    if (isMarkdown(url)) {
      const path = fileURLToPath(withoutQuery(url));
      const source =
        basename(path) === "SKILL.md"
          ? [
              `import { loadSkill } from ${JSON.stringify(supportModuleUrl)};`,
              `export default await loadSkill(${JSON.stringify(path)});`,
            ].join("\n")
          : `export default ${JSON.stringify(readFileSync(path, "utf8"))};`;
      return { format: "module", source, shortCircuit: true };
    }
    if (!TYPESCRIPT_PATTERN.test(new URL(url).pathname)) {
      return nextLoad(url, context);
    }
    const path = fileURLToPath(url);
    const { code } = transformSync(readFileSync(path, "utf8"), {
      mode: "strip-only",
      filename: path,
    });
    return { format: "module", source: code, shortCircuit: true };
  }

  return { resolve, load };
}

function isMarkdown(specifier) {
  return /\.md$/i.test(withoutQuery(specifier));
}

/** A specifier without its query or fragment. */
function withoutQuery(specifier) {
  return specifier.split(/[?#]/, 1)[0] ?? specifier;
}

function isRelativeOrAbsolute(specifier) {
  return specifier.startsWith(".") || specifier.startsWith("/");
}

function isBare(specifier) {
  return !isRelativeOrAbsolute(specifier) && !/^[a-z][a-z0-9+.-]*:/i.test(specifier);
}
