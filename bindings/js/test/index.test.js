import assert from "node:assert/strict";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { ChaperoneError, checkPolicy, scrub, verifyReceipts } from "../index.js";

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
