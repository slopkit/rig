import { encodeAttachResize } from "../../../runtime/src/attach-resize.ts";

export type TerminalSizeSource = {
  columns?: number;
  rows?: number;
  on?(event: "resize", listener: () => void): void;
  off?(event: "resize", listener: () => void): void;
};

export function readLocalTerminalSize(
  stdout: TerminalSizeSource = process.stdout,
): { cols: number; rows: number } {
  return {
    cols: stdout.columns && stdout.columns > 0 ? stdout.columns : 80,
    rows: stdout.rows && stdout.rows > 0 ? stdout.rows : 24,
  };
}

/** Send the current TTY size and follow later window changes. */
export function wireAttachResize(
  send: (data: string) => void,
  stdout: TerminalSizeSource = process.stdout,
): () => void {
  const sendSize = () => send(encodeAttachResize(readLocalTerminalSize(stdout)));
  sendSize();
  stdout.on?.("resize", sendSize);
  process.on("SIGWINCH", sendSize);
  return () => {
    stdout.off?.("resize", sendSize);
    process.off("SIGWINCH", sendSize);
  };
}
