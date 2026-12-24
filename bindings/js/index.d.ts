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

export declare class Refused extends ChaperoneError {}
export declare class ToolError extends ChaperoneError {}

/**
 * Put a function behind the policy gate. The policy names it by `tool`, by
 * default its own name. Resolves to the function's value, redacted, or to
 * truncated text when that is over the output ceiling.
 */
export declare function harden<A extends unknown[], R>(
  fn: (...args: A) => R,
  options?: Options & { tool?: string; policy?: string; receipts?: string },
): (...args: A) => Promise<Awaited<R> | string>;
