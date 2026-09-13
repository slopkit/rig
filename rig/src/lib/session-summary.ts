/** Human-readable session create output. No raw JSON. */

export function formatSessionStarted(
  session: {
    id: string;
    name?: string;
    agent: string;
    backend: string;
    status: string;
  },
  runtimeUrl: string,
  opts?: { login?: string },
): string {
  const name = session.name ?? session.id;
  let origin = runtimeUrl.replace(/\/$/, "");
  try {
    origin = new URL(runtimeUrl).origin;
  } catch {
    // keep the trimmed url
  }
  const page = new URL(`/sessions/${encodeURIComponent(name)}`, `${origin}/`);
  if (opts?.login) page.searchParams.set("login", opts.login);
  return [
    `${name}  ${session.status}`,
    page.toString(),
    `agent    ${session.agent}`,
    `backend ${session.backend}`,
    `id       ${session.id}`,
  ].join("\n");
}
