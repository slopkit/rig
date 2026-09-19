export declare function jsonByteLength(value: unknown): number;
export declare function packChunks<T>(items: T[], maxBytes: number, envelope: (batch: T[]) => unknown): T[][];
