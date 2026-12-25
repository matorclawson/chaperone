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

export type JsonValue =
  | null
  | boolean
  | number
  | string
  | JsonValue[]
  | { [key: string]: JsonValue };

/**
 * Put a function behind the policy gate. The policy names it by `tool`, by
 * default its own name. Resolves to the function's value after the gate, which
 * need not have the function's own type: redaction can turn any part of it into
 * a string, returning nothing gives null, and a value over the output ceiling
 * comes back as truncated text. Check the shape before using it.
 */
export declare function harden<A extends unknown[]>(
  fn: (...args: A) => unknown,
  options?: Options & {
    tool?: string;
    policy?: string;
    receipts?: string;
    /** Write v2 receipts, which signed approval needs. */
    receiptsV2?: boolean;
  },
): (...args: A) => Promise<JsonValue>;
