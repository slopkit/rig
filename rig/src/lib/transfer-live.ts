import { renderTransferLine, renderTransferTui, type TransferState } from "./transfer.ts";

export type LiveTransfer = {
  update: (state: TransferState) => void;
  finish: (state?: TransferState) => void;
};

export type LiveTransferOpts = {
  tty?: boolean;
  write?: (text: string) => void;
  schedule?: (tick: () => void) => () => void;
};

function envNoTui(): boolean {
  return process.env.RIG_NO_PICK === "1" || process.env.RIG_NO_TUI === "1";
}

function isBusy(state: TransferState): boolean {
  return state.units.some((unit) => unit.status === "building" || unit.status === "pushing");
}

function defaultSchedule(tick: () => void): () => void {
  const id = setInterval(tick, 80);
  return () => clearInterval(id);
}

/** Live TTY frame on stderr; one line per update when not a TTY. */
export function createLiveTransfer(opts: LiveTransferOpts = {}): LiveTransfer {
  const write = opts.write ?? ((text) => {
    process.stderr.write(text);
  });
  const tty =
    opts.tty ??
    (!envNoTui() && process.stderr.isTTY === true);
  const schedule = opts.schedule ?? defaultSchedule;
  let lastLines = 0;
  let lastLine = "";
  let spin = 0;
  let current: TransferState | undefined;
  let stopSpin: (() => void) | undefined;

  const halt = () => {
    stopSpin?.();
    stopSpin = undefined;
  };

  const paint = (state: TransferState, final: boolean) => {
    current = state;
    if (!tty) {
      const line = renderTransferLine(state);
      if (line !== lastLine) {
        write(`${line}\n`);
        lastLine = line;
      }
      return;
    }
    const frame = renderTransferTui(state, spin);
    const lines = frame.split("\n").length;
    if (lastLines > 0) write(`\x1b[${lastLines}A\x1b[0J`);
    write(`${frame}\n`);
    lastLines = lines;
    if (final) {
      halt();
      lastLines = 0;
      return;
    }
    if (isBusy(state)) {
      if (!stopSpin) {
        stopSpin = schedule(() => {
          spin++;
          if (current) paint(current, false);
        });
      }
    } else {
      halt();
    }
  };

  return {
    update: (state) => paint(state, false),
    finish: (state) => {
      halt();
      if (state) paint(state, true);
      else if (tty && lastLines > 0) lastLines = 0;
    },
  };
}
