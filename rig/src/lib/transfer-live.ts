import { renderTransferLine, renderTransferTui, type TransferState } from "./transfer.ts";

export type LiveTransfer = {
  update: (state: TransferState) => void;
  finish: (state?: TransferState) => void;
};

function envNoTui(): boolean {
  return process.env.RIG_NO_PICK === "1" || process.env.RIG_NO_TUI === "1";
}

/** Live TTY frame on stderr; one line per update when not a TTY. */
export function createLiveTransfer(
  opts: {
    tty?: boolean;
    write?: (text: string) => void;
  } = {},
): LiveTransfer {
  const write = opts.write ?? ((text) => {
    process.stderr.write(text);
  });
  const tty =
    opts.tty ??
    (!envNoTui() && process.stderr.isTTY === true);
  let lastLines = 0;
  let lastLine = "";

  const paint = (state: TransferState, final: boolean) => {
    if (!tty) {
      const line = renderTransferLine(state);
      if (line !== lastLine) {
        write(`${line}\n`);
        lastLine = line;
      }
      return;
    }
    const frame = renderTransferTui(state);
    const lines = frame.split("\n").length;
    if (lastLines > 0) write(`\x1b[${lastLines}A\x1b[0J`);
    write(`${frame}\n`);
    lastLines = lines;
    if (final) lastLines = 0;
  };

  return {
    update: (state) => paint(state, false),
    finish: (state) => {
      if (state) paint(state, true);
      else if (tty && lastLines > 0) lastLines = 0;
    },
  };
}
