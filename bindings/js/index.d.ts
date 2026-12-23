export declare class ChaperoneError extends Error {}

export interface Options {
  /** Path to the binary; else CHAPERONE_BIN, else PATH. */
  binary?: string;
}

export declare function scrub(text: string, options?: Options & { maxBytes?: number }): string;
export declare function checkPolicy(path: string, options?: Options): void;
export declare function verifyReceipts(
  path: string,
  options?: Options,
): { count: number; sha256: string };
