import { AsyncLocalStorage } from "node:async_hooks";
import {
  renderTransferLine,
  type TransferState,
} from "../../rig/src/lib/transfer.ts";

export type ProgressUpdate = {
  message: string;
  transfer?: TransferState;
};

const storage = new AsyncLocalStorage<(update: ProgressUpdate) => void>();

export function withSessionProgress<T>(
  report: (update: ProgressUpdate) => void,
  fn: () => Promise<T>,
): Promise<T> {
  return storage.run(report, fn);
}

export function reportProgress(message: string): void {
  storage.getStore()?.({ message });
}

export function reportTransfer(state: TransferState): void {
  storage.getStore()?.({ message: renderTransferLine(state), transfer: state });
}
