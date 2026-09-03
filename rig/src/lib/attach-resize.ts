import {
  encodeAttachResize,
  type AttachResize,
} from "../../../runtime/src/attach-resize.ts";

export type TerminalSizeSource = {
  columns?: number;
  rows?: number;
  on?(event: "resize", listener: () => void): void;
  off?(event: "resize", listener: () => void): void;
};

export function readLocalTerminalSize(
  stdout: TerminalSizeSource = process.stdout,
): AttachResize {
  return {
    cols: stdout.columns && stdout.columns > 0 ? stdout.columns : 80,
    rows: stdout.rows && stdout.rows > 0 ? stdout.rows : 24,
  };
}

/** Send the current TTY size and follow later window changes. Same size is sent once. */
export function wireAttachResize(
  send: (data: Uint8Array) => void,
  stdout: TerminalSizeSource = process.stdout,
): () => void {
  let last = "";
  const sendSize = () => {
    const size = readLocalTerminalSize(stdout);
    const key = `${size.cols}x${size.rows}`;
    if (key === last) return;
    last = key;
    send(encodeAttachResize(size));
  };
  sendSize();
  stdout.on?.("resize", sendSize);
  process.on("SIGWINCH", sendSize);
  return () => {
    stdout.off?.("resize", sendSize);
    process.off("SIGWINCH", sendSize);
  };
}
