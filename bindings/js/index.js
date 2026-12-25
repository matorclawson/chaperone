// Run the `chaperone` binary. Every failure throws ChaperoneError.
import { spawn, spawnSync } from "node:child_process";
import { resolve } from "node:path";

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

/** The function did not run: denied, a dry run, or a repeat over the cap. */
export class Refused extends ChaperoneError {
  name = "Refused";
}

/** The function threw. The message is its own, redacted. */
export class ToolError extends ChaperoneError {
  name = "ToolError";
}

// The gate reads at most this much in one message, this deeply nested.
const MAX_LINE = 16 * 1024 * 1024;
const MAX_DEPTH = 56;
const SURROGATE = /\p{Surrogate}/u;

// A plain copy of a JSON value. Anything that would be silently changed on the
// way is refused, except that with `loose` an undefined property is left out.
function copy(value, loose, depth = 0) {
  if (depth > MAX_DEPTH) throw new TypeError("nested too deeply");
  if (value === null || typeof value === "boolean") return value;
  if (typeof value === "number" && Number.isFinite(value)) {
    if (!loose && Object.is(value, -0)) {
      throw new TypeError("negative zero cannot be preserved in JSON");
    }
    return value;
  }
  if (typeof value === "string" && !SURROGATE.test(value)) return value;
  if (Array.isArray(value)) {
    return Array.from(value, (item) => copy(item, loose, depth + 1));
  }
  const prototype = typeof value === "object" ? Object.getPrototypeOf(value) : undefined;
  if (prototype !== Object.prototype && prototype !== null) {
    throw new TypeError("not a JSON value");
  }
  let entries = Object.entries(value);
  if (loose) entries = entries.filter(([, item]) => item !== undefined);
  return Object.fromEntries(
    entries.map(([key, item]) => {
      if (SURROGATE.test(key)) throw new TypeError("not a JSON value");
      return [key, copy(item, loose, depth + 1)];
    }),
  );
}

function encode(message) {
  const line = `${JSON.stringify(message)}\n`;
  if (Buffer.byteLength(line) > MAX_LINE) throw new TypeError("more than 16 MiB");
  return line;
}

function failure(id, text) {
  const message = text.slice(0, 1024 * 1024).replace(new RegExp(SURROGATE, "gu"), "\ufffd");
  return encode({ jsonrpc: "2.0", id, error: { code: -32000, message } });
}

function describe(error) {
  try {
    return error instanceof Error ? `${error.name}: ${error.message}` : `thrown: ${String(error)}`;
  } catch {
    return "the function threw, and its message could not be read";
  }
}

// One `chaperone gate` process. It is shared by every function hardened with
// the same settings, and kept, so that the repeat caps count across calls and a
// receipt log has one writer. A gate that died is not replaced: a new one would
// have forgotten the calls already made.
class Gate {
  calls = 0;
  #command;
  #child;
  #dead = false;
  #turn = Promise.resolve();
  #buffer = "";
  #waiting;

  constructor(command) {
    this.#command = command;
  }

  // One message and its answer at a time, never held while a function runs.
  exchange(id, line) {
    const turn = this.#turn.then(() => this.#swap(id, line));
    this.#turn = turn.catch(() => {});
    return turn;
  }

  #start() {
    // The gate ignores Ctrl-C, which reaches it too, so that it can finish
    // writing a receipt.
    const args = ["-c", 'trap "" INT; exec "$@"', "sh", ...this.#command];
    const child = spawn("/bin/sh", args, { stdio: ["pipe", "pipe", "inherit"] });
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      this.#buffer += chunk;
      const end = this.#buffer.indexOf("\n");
      if (end < 0) return;
      const answer = this.#buffer.slice(0, end);
      this.#buffer = this.#buffer.slice(end + 1);
      this.#waiting?.resolve(answer);
    });
    const stopped = () => {
      this.#dead = true;
      this.#waiting?.reject(
        new ChaperoneError("the chaperone gate stopped; see its message above"),
      );
    };
    child.on("error", stopped);
    child.on("close", stopped);
    child.stdin.on("error", stopped);
    this.#child = child;
  }

  // An idle gate must not keep the program alive.
  #hold(on) {
    for (const handle of [this.#child, this.#child.stdin, this.#child.stdout]) {
      handle[on ? "ref" : "unref"]?.();
    }
  }

  async #swap(id, line) {
    if (this.#dead) throw new ChaperoneError("the chaperone gate stopped");
    try {
      if (!this.#child) this.#start();
      this.#hold(true);
      const answer = await new Promise((resolveWith, reject) => {
        this.#waiting = { resolve: resolveWith, reject };
        this.#child.stdin.write(line);
      });
      const reply = JSON.parse(answer);
      if (reply.id !== id) throw new ChaperoneError("the chaperone gate answered another call");
      return reply;
    } catch (error) {
      this.#dead = true;
      this.#child?.kill("SIGKILL");
      throw error;
    } finally {
      this.#waiting = undefined;
      if (this.#child) this.#hold(false);
    }
  }
}

const gates = new Map();

function gateFor({ policy, receipts, binary, receiptsV2 }) {
  const command = [binary || process.env.CHAPERONE_BIN || "chaperone", "gate"];
  if (policy !== undefined) command.push("--policy", resolve(policy));
  if (receipts !== undefined) command.push("--receipts", resolve(receipts));
  if (receiptsV2) command.push("--receipts-v2");
  const key = JSON.stringify(command);
  if (!gates.has(key)) gates.set(key, new Gate(command));
  return gates.get(key);
}

// The text of a reply that stands in place of the function's value.
function said(reply) {
  if (reply.error) return String(reply.error.message);
  return (reply.result?.content ?? []).map((block) => String(block.text ?? "")).join("\n");
}

export function harden(fn, { tool = fn.name, ...options } = {}) {
  if (fn.constructor.name.includes("GeneratorFunction")) {
    throw new TypeError("harden does not handle generator functions");
  }
  if (!tool) throw new TypeError("harden needs a tool name");

  return async function hardened(...given) {
    const gate = gateFor(options);
    const id = ++gate.calls;
    let approved;
    let request;
    try {
      approved = copy(given, false);
      const params = { name: tool, arguments: { args: approved } };
      request = encode({ jsonrpc: "2.0", id, method: "tools/call", params });
    } catch (error) {
      throw new ChaperoneError(`arguments of ${tool} are not JSON: ${error.message}`);
    }
    const answer = await gate.exchange(id, request);
    if (answer.method !== "tools/call") throw new Refused(said(answer));

    let line;
    let threw = false;
    try {
      const value = await fn.apply(this, approved);
      const result = { value: value === undefined ? null : copy(value, true) };
      line = encode({ jsonrpc: "2.0", id, result });
    } catch (error) {
      threw = true;
      line = failure(id, describe(error));
    }
    const reply = await gate.exchange(id, line);
    if (threw) throw new ToolError(said(reply));
    if (reply.error || (reply.result.isError && !("value" in reply.result))) {
      throw new ChaperoneError(said(reply));
    }
    return "value" in reply.result ? reply.result.value : said(reply);
  };
}
