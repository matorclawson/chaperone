import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { mountIntervention, renderIntervention, renderResult } from "../index.js";

const fixtures = new URL("../../contracts/chaperone-v2/fixtures/cards.json", import.meta.url);
const [intervention, result] = JSON.parse(readFileSync(fixtures, "utf8"));
const before = () => Date.parse(intervention.expires_at) - 60_000;

// Enough of an element for the mount: the buttons named in the HTML.
function element() {
  const status = { textContent: "" };
  let buttons = [];
  return {
    status,
    get buttons() {
      return buttons;
    },
    set innerHTML(html) {
      this.html = html;
      buttons = [...html.matchAll(/data-decision="([a-z-]+)"/g)].map(([, decision]) => ({
        dataset: { decision },
        disabled: false,
        addEventListener(_, listener) {
          this.click = listener;
        },
      }));
    },
    querySelectorAll: () => buttons,
    querySelector: () => status,
  };
}

test("the fixture cards render, without the challenge", () => {
  const html = renderIntervention(intervention);
  assert.match(html, /Approve Once/);
  assert.match(html, /Would return the sample number\./);
  assert.ok(!html.includes(intervention.challenge));
  assert.ok(!html.includes('data-decision="edit"'));
  assert.ok(renderIntervention({ ...intervention, can_edit: true }).includes('"edit"'));
  assert.match(renderResult(result), /Completed/);
  assert.match(renderResult({ ...result, outcome: "uncertain" }), /Outcome unknown/);
});

test("text stays text", () => {
  const summary = '<img src=x onerror="a()"> & \u202eevil\u200b\u0007';
  const html = renderIntervention({ ...intervention, summary, tool: "<script>" });
  assert.ok(!/<img|<script|\u202e|\u200b|\u0007/.test(html), html);
  assert.ok(html.includes("&lt;img") && html.includes("\\u{202e}"), html);
});

test("anything the schema refuses throws, without repeating it", () => {
  const { summary, ...short } = intervention;
  for (const bad of [
    null,
    short,
    { ...intervention, extra: 1 },
    { ...intervention, risk_class: 'low" onmouseover="x' },
    { ...intervention, expires_at: "2026-13-99T99:99:99Z" },
    { ...intervention, attempt_id: `${intervention.attempt_id}\n` },
    { ...intervention, challenge: "short-secret" },
    { ...intervention, summary: "x".repeat(1025) },
    result,
  ]) {
    assert.throws(
      () => renderIntervention(bad),
      (e) => e instanceof TypeError && !e.message.includes("short-secret"),
    );
  }
  assert.throws(() => renderResult({ ...result, outcome: "ok" }), TypeError);
});

test("one decision, and none after expiry", async () => {
  const host = element();
  const sent = [];
  mountIntervention(host, intervention, (d) => sent.push(d), { now: before });
  const [approve, deny] = host.buttons;
  await approve.click();
  await deny.click();
  assert.deepEqual(sent, [
    {
      attempt_id: intervention.attempt_id,
      challenge: intervention.challenge,
      decision: "approve-once",
    },
  ]);
  assert.ok(approve.disabled && deny.disabled);

  let time = before();
  const late = element();
  mountIntervention(late, intervention, (d) => sent.push(d), { now: () => time });
  time += 120_000;
  await late.buttons[0].click();
  assert.equal(sent.length, 1);
  assert.match(late.status.textContent, /expired/);

  const lost = element();
  const close = mountIntervention(
    lost,
    intervention,
    () => Promise.reject(new Error("offline")),
    { now: before },
  );
  await lost.buttons[0].click();
  assert.match(lost.status.textContent, /Could not confirm/);
  assert.ok(lost.buttons.every((b) => b.disabled));
  close();
});
