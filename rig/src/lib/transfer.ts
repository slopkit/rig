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
  patch: Partial<Pick<TransferUnit, "status" | "sizeBytes">>,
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
  const size = sizeBytes > 0 ? `  ·  ${formatPushBytes(sizeBytes)}` : "";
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

export function renderTransferTui(state: TransferState, frame = 0): string {
  const rows = state.units.map((unit, index) => {
    const mark = unitMark(unit.status, frame);
    const size = unit.sizeBytes != null ? formatPushBytes(unit.sizeBytes) : "—";
    const branch = index === state.units.length - 1 ? "└─" : "├─";
    return `${branch} ${unit.name.padEnd(16)} ${size.padStart(7)}  ${mark}`;
  });
  return [`${state.action} ${state.title}`, ...rows, renderTransferCounts(state)].join(
    "\n",
  );
}
