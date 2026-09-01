import pkg from "../package.json" with { type: "json" };

/** Supervisor version. Kit restarts a background runtime when this does not match. */
export const RUNTIME_VERSION: string = pkg.version;
