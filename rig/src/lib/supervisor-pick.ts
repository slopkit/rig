/** Arrow-key picker for `rig supervisor switch` with no name. */

export type PickIO = {
  stdin: { read: (size: number) => Uint8Array | number | null; setRawMode?: (on: boolean) => void };
  stdout: { write: (chunk: string) => number | boolean };
};

export function renderPicker(labels: string[], index: number): string {
  return labels
    .map((label, i) => `${i === index ? "▸" : " "} ${label}`)
    .join("\n");
}

/**
 * Interactive picker. Returns the chosen label, or null if cancelled.
 * Tests inject `readKey` instead of raw stdin.
 */
export async function pickLabel(
  labels: string[],
  opts: {
    io?: PickIO;
    readKey?: () => Promise<string | null>;
  } = {},
): Promise<string | null> {
  if (labels.length === 0) return null;
  let index = 0;
  const io = opts.io ?? {
    stdin: process.stdin,
    stdout: process.stderr,
  };
  const write = (text: string) => {
    io.stdout.write(text);
  };
  const paint = () => {
    write(`${renderPicker(labels, index)}\n`);
  };

  paint();
  const readKey =
    opts.readKey ??
    (async () => {
      const raw = io.stdin.setRawMode;
      raw?.(true);
      try {
        const chunk = io.stdin.read(16);
        if (chunk === null || typeof chunk === "number") return null;
        return new TextDecoder().decode(chunk);
      } finally {
        raw?.(false);
      }
    });

  while (true) {
    const key = await readKey();
    if (key === null || key === "\x03" || key === "q") return null;
    if (key === "\r" || key === "\n") return labels[index] ?? null;
    if (key === "\x1b[A" || key === "k") index = (index - 1 + labels.length) % labels.length;
    else if (key === "\x1b[B" || key === "j") index = (index + 1) % labels.length;
    else continue;
    write("\x1b[1A".repeat(labels.length));
    paint();
  }
}
