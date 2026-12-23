// Run the `chaperone` binary. Every failure throws ChaperoneError.
import { spawnSync } from "node:child_process";

export class ChaperoneError extends Error {
  name = "ChaperoneError";
}

function run(args, { binary } = {}, input = "") {
  const exe = binary || process.env.CHAPERONE_BIN || "chaperone";
  const done = spawnSync(exe, args, {
    input,
    timeout: 60_000,
    maxBuffer: 64 * 1024 * 1024,
  });
  if (done.error) {
    throw new ChaperoneError(`cannot run chaperone: ${done.error.message}`);
  }
  if (done.status !== 0) {
    const message = done.stderr.toString("utf8").trim();
    throw new ChaperoneError(message || `chaperone exited with ${done.status ?? done.signal}`);
  }
  return done.stdout.toString("utf8");
}

export function scrub(text, { maxBytes, binary } = {}) {
  const args = maxBytes === undefined ? ["scrub"] : ["scrub", "--max-bytes", String(maxBytes)];
  return run(args, { binary }, text);
}

export function checkPolicy(path, options) {
  run(["policy", "check", path], options);
}

export function verifyReceipts(path, options) {
  const out = run(["receipts", "verify", path], options);
  const found = /^ok: (\d+) receipt\(s\), head ([0-9a-f]{64})\n$/.exec(out);
  if (!found) {
    throw new ChaperoneError("unexpected output from chaperone");
  }
  return { count: Number(found[1]), sha256: found[2] };
}
