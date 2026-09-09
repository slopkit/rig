import { parseArgs, type ParseArgsOptionsConfig } from "util";

export function parseCli<T extends ParseArgsOptionsConfig>(args: string[], options: T) {
  return parseArgs({
    args,
    options,
    strict: true,
    allowPositionals: true,
  });
}
