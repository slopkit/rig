/** Turn a thrown value into prompt `output` without leaking a stack. */

export function describeError(error) {
  if (!(error instanceof Error)) return stringifyUnknown(error);
  const parts = [error.message];
  const own = ownFields(error);
  if (own) parts.push(own);
  if (error.cause !== undefined) {
    const cause = formatCause(error.cause);
    if (cause && cause !== error.message) parts.push(cause);
  }
  return parts.filter(Boolean).join("\n");
}

/** FlueError carries caller-safe prose in `type` + `details` on the error. */
function ownFields(error) {
  const bits = [error.type, error.details].filter(
    (value) => typeof value === "string" && value.trim(),
  );
  return bits.filter((value, index, all) => all.indexOf(value) === index).join(": ");
}

function formatCause(cause) {
  if (cause instanceof Error) return describeError(cause);
  if (cause && typeof cause === "object") {
    const record = /** @type {Record<string, unknown>} */ (cause);
    const bits = [record.type, record.name, record.message, record.details]
      .filter((value) => typeof value === "string" && value.trim())
      .filter((value, index, all) => all.indexOf(value) === index);
    if (bits.length) return bits.join(": ");
    return stringifyUnknown(cause);
  }
  return String(cause);
}

function stringifyUnknown(value) {
  if (typeof value === "string") return value;
  try {
    return JSON.stringify(value) ?? String(value);
  } catch {
    return String(value);
  }
}
