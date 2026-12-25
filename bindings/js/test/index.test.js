import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  ChaperoneError,
  Refused,
  ToolError,
  checkPolicy,
  harden,
  scrub,
  verifyReceipts,
} from "../index.js";

// The gate keeps its cap counts under HOME.
process.env.HOME = mkdtempSync(join(tmpdir(), "chaperone-home-"));
after(() => rmSync(process.env.HOME, { recursive: true, force: true }));

const at = (path) => fileURLToPath(new URL(`../../../${path}`, import.meta.url));

test("scrub", () => {
  assert.equal(scrub("password=hunter2"), "password=[REDACTED:secret]");
  assert.ok(Buffer.byteLength(scrub("é".repeat(100), { maxBytes: 41 })) <= 41);
});

test("policy and receipts", () => {
  checkPolicy(at("examples/chaperone.yaml"));
  assert.throws(() => checkPolicy(at("README.md")), ChaperoneError);
  assert.equal(verifyReceipts(at("contracts/chaperone-v1/fixtures/receipts.jsonl")).count, 3);
  assert.throws(() => verifyReceipts(at("README.md")), ChaperoneError);
});

test("a missing binary throws", () => {
  assert.throws(() => scrub("password=hunter2", { binary: "/nonexistent" }), ChaperoneError);
});

test("harden", async (t) => {
  const folder = mkdtempSync(join(tmpdir(), "chaperone-"));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const policy = join(folder, "chaperone.yaml");
  const receipts = join(folder, "receipts.jsonl");
  writeFileSync(
    policy,
    "version: 1\nlimits:\n  max_repeats: 2\ntools:\n" +
      "  send:\n    mode: allow-write\n  drop:\n    mode: deny\n" +
      "  big:\n    mode: allow-write\n    max_output_bytes: 200\n",
  );
  const ran = [];
  const wrap = (fn, tool) => harden(fn, { policy, receipts, tool });

  const send = wrap(async function send(to, extra) {
    ran.push(to);
    if (to === "fail") throw new Error("password=hunter2");
    if (extra) extra.seen = true;
    return { to, password: "hunter2", skipped: undefined };
  });
  const extra = {};
  assert.deepEqual(await send("a", extra), { to: "a", password: "[REDACTED:secret]" });
  assert.deepEqual(extra, {}, "the function gets a copy");
  await assert.rejects(send("fail"), (e) => e instanceof ToolError && !/hunter2/.test(e.message));
  await assert.rejects(wrap(() => ran.push("drop"), "drop")(), Refused);
  assert.match(await wrap(() => "word ".repeat(500), "big")(), /truncated/);

  // Refused before the gate sees them.
  const cycle = [];
  cycle.push(cycle);
  for (const bad of [undefined, NaN, 1n, new Date(), new Map(), () => {}, "\udcff", cycle]) {
    await assert.rejects(send(bad), { name: "ChaperoneError" });
  }
  for (const bad of [-0, { nested: [-0] }]) {
    await assert.rejects(send(bad), /negative zero cannot be preserved in JSON/);
  }
  // A result that cannot be sent is the function's failure; the gate lives on.
  const results = [new Date(), "\udcff", cycle, undefined];
  const odd = wrap((n) => results[n], "send");
  for (const n of [0, 1, 2]) await assert.rejects(odd(n), ToolError);
  assert.equal(await odd(3), null);
  // Why the declared result is any JSON value: redaction can change a type.
  const counted = wrap(() => ({ usage: { tokens: 12 } }), "send");
  assert.equal(typeof (await counted()).usage.tokens, "string");

  // Calls made at once each get their own answer, and the caps count them.
  const both = await Promise.allSettled([send("b"), send("b"), send("b")]);
  assert.deepEqual(both.map((r) => r.status), ["fulfilled", "fulfilled", "rejected"]);
  assert.ok(both[2].reason instanceof Refused);
  assert.deepEqual(ran, ["a", "fail", "b", "b"]);
  assert.ok(!readFileSync(receipts, "utf8").includes("hunter2"));
  assert.ok(verifyReceipts(receipts).count > 0);

  assert.throws(() => harden(function* g() {}), TypeError);
  assert.throws(() => harden(async function* g() {}), TypeError);
  await assert.rejects(harden(() => 1, { tool: "send", binary: "/nonexistent" })(), ChaperoneError);
});

test("harden writes v2 receipts when asked", async (t) => {
  const folder = mkdtempSync(join(tmpdir(), "chaperone-"));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const policy = join(folder, "chaperone.yaml");
  const receipts = join(folder, "receipts.jsonl");
  writeFileSync(policy, "version: 1\ntools:\n  t:\n    mode: allow-write\n");
  const one = harden(() => 1, { policy, receipts, tool: "t", receiptsV2: true });
  assert.equal(await one(), 1);
  assert.match(readFileSync(receipts, "utf8"), /side-effect-receipt\/v2/);
});
