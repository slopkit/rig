export type TransferUnitStatus =
  | "pending"
  | "building"
  | "pushing"
  | "done"
  | "skipped";

export type TransferUnit = {
  name: string;
  status: TransferUnitStatus;
  sizeBytes?: number;
  doneBytes?: number;
  expectedBytes?: number;
};

export type TransferState = {
  action: "push" | "pull";
  title: string;
  units: TransferUnit[];
};

export type TransferCounts = {
  pushed: number;
  building: number;
  total: number;
  sizeBytes: number;
};

export function createTransfer(
  action: TransferState["action"],
  title: string,
  names: string[],
): TransferState {
  return {
    action,
    title,
    units: names.map((name) => ({ name, status: "pending" })),
  };
}

export function setUnit(
  state: TransferState,
  name: string,
  patch: Partial<Pick<TransferUnit, "status" | "sizeBytes" | "doneBytes" | "expectedBytes">>,
): TransferState {
  return {
    ...state,
    units: state.units.map((unit) =>
      unit.name === name ? { ...unit, ...patch } : unit,
    ),
  };
}

export function transferCounts(state: TransferState): TransferCounts {
  let pushed = 0;
  let building = 0;
  let sizeBytes = 0;
  for (const unit of state.units) {
    if (unit.status === "done" || unit.status === "skipped") pushed++;
    if (unit.status === "building" || unit.status === "pushing") building++;
    if (unit.sizeBytes) sizeBytes += unit.sizeBytes;
  }
  return { pushed, building, total: state.units.length, sizeBytes };
}

export function formatPushBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const value =
    bytes < 1024 * 1024
      ? bytes / 1024
      : bytes < 1024 * 1024 * 1024
        ? bytes / (1024 * 1024)
        : bytes / (1024 * 1024 * 1024);
  const unit =
    bytes < 1024 * 1024 ? "KiB" : bytes < 1024 * 1024 * 1024 ? "MiB" : "GiB";
  const rounded = value >= 10 ? value.toFixed(0) : value.toFixed(1);
  return `${rounded.replace(/\.0$/, "")} ${unit}`;
}

export function renderTransferCounts(state: TransferState): string {
  const { pushed, building, total, sizeBytes } = transferCounts(state);
  let doneBytes = 0;
  for (const unit of state.units) {
    if (unit.doneBytes) doneBytes += unit.doneBytes;
  }
  const size =
    sizeBytes > 0 && doneBytes > 0
      ? `  ·  ${formatPushBytes(doneBytes)} / ${formatPushBytes(sizeBytes)}`
      : sizeBytes > 0
        ? `  ·  ${formatPushBytes(sizeBytes)}`
        : "";
  const done = state.action === "pull" ? "pulled" : "pushed";
  const busy = state.action === "pull" ? "pulling" : "building";
  return `${pushed} ${done} · ${building} ${busy} · ${total} total${size}`;
}

export function renderTransferLine(state: TransferState): string {
  return `${state.action} ${state.title}  ${renderTransferCounts(state)}`;
}

const MARK: Record<TransferUnitStatus, string> = {
  pending: "·",
  building: "◐",
  pushing: "↑",
  done: "✓",
  skipped: "=",
};

export const SPIN_FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"] as const;

function unitMark(status: TransferUnitStatus, frame: number): string {
  if (status === "building" || status === "pushing") {
    return SPIN_FRAMES[frame % SPIN_FRAMES.length]!;
  }
  return MARK[status];
}

export function renderProgressBar(done: number, expected: number, width = 10): string {
  const total = Math.max(expected, done, 1);
  const filled = Math.round(Math.min(1, done / total) * width);
  return `${"█".repeat(filled)}${"░".repeat(width - filled)}  ${formatPushBytes(done)} / ${formatPushBytes(expected)}`;
}

function unitBarTotal(unit: TransferUnit): number | undefined {
  if (unit.sizeBytes && unit.sizeBytes > 0) return unit.sizeBytes;
  if (unit.expectedBytes && unit.expectedBytes > 0) return unit.expectedBytes;
  return undefined;
}

function unitBarDone(unit: TransferUnit, total: number): number {
  if (unit.status === "done" || unit.status === "skipped") {
    return unit.sizeBytes ?? unit.doneBytes ?? total;
  }
  return unit.doneBytes ?? 0;
}

export function renderTransferTui(state: TransferState, frame = 0): string {
  const rows = state.units.map((unit, index) => {
    const mark = unitMark(unit.status, frame);
    const size = unit.sizeBytes != null ? formatPushBytes(unit.sizeBytes) : "—";
    const branch = index === state.units.length - 1 ? "└─" : "├─";
    const total = unitBarTotal(unit);
    const right =
      total != null
        ? renderProgressBar(unitBarDone(unit, total), total)
        : `${size.padStart(7)}  ${mark}`;
    return `${branch} ${unit.name.padEnd(16)} ${right}`;
  });
  return [`${state.action} ${state.title}`, ...rows, renderTransferCounts(state)].join(
    "\n",
  );
}
