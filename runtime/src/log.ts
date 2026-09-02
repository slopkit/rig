/** Supervisor log line — stderr so journald / `kubectl logs` keep it. */
export function runtimeLog(message: string): void {
  console.error(`[rig-runtime] ${message}`);
}
