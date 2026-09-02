import { AsyncLocalStorage } from "node:async_hooks";

const storage = new AsyncLocalStorage<(message: string) => void>();

export function withSessionProgress<T>(
  report: (message: string) => void,
  fn: () => Promise<T>,
): Promise<T> {
  return storage.run(report, fn);
}

export function reportProgress(message: string): void {
  storage.getStore()?.(message);
}
