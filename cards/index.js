// Chaperone approval and result cards, as contracts/chaperone-v2/CARDS.md
// describes them. No dependencies. The host owns the decision channel: a card
// only reports which button was pressed, and authorizes nothing.

const ATTEMPT_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const SHA256 = /^[0-9a-f]{64}$/;
const TIMESTAMP = /^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$/;

const text = (max, min = 1) => (v) => {
  if (typeof v !== "string") return false;
  const length = [...v].length;
  return length >= min && length <= max;
};
const matching = (pattern) => (v) => typeof v === "string" && pattern.test(v) && !v.includes("\n");
const one = (...values) => (v) => values.includes(v);
// A day that does not exist, such as 30 February, is not moved to the next one:
// what is shown must be what is enforced.
const instant = (v) => {
  // Year 0000 is refused, as the contract's validator refuses it.
  if (!matching(TIMESTAMP)(v) || v.startsWith("0000")) return false;
  const at = Date.parse(v);
  return !Number.isNaN(at) && new Date(at).toISOString() === `${v.slice(0, -1)}.000Z`;
};

const SHAPES = {
  "chaperone.intervention-card/v1": {
    attempt_id: matching(ATTEMPT_ID),
    tool: text(256),
    summary: text(1024),
    dry_run_diff: text(4096),
    risk_class: one("low", "medium", "high"),
    idempotency_key: matching(SHA256),
    expires_at: instant,
    challenge: text(4096, 16),
    can_edit: (v) => typeof v === "boolean",
  },
  "chaperone.result-card/v1": {
    attempt_id: matching(ATTEMPT_ID),
    receipt_sha256: matching(SHA256),
    outcome: one("completed", "tool-error", "not-dispatched", "uncertain"),
    summary: text(1024),
  },
};
const OPTIONAL = ["dry_run_diff"];

/** Throws unless the card is exactly one the schema allows. */
function check(card, schema) {
  const shape = SHAPES[schema];
  const fail = (what) => {
    // The value is never repeated: it may be the challenge.
    throw new TypeError(`not a ${schema}: ${what}`);
  };
  if (card === null || typeof card !== "object" || card.schema !== schema) fail("schema");
  for (const key of Object.keys(card)) {
    if (key !== "schema" && !Object.hasOwn(shape, key)) fail("an unknown field");
  }
  for (const [key, valid] of Object.entries(shape)) {
    if (!Object.hasOwn(card, key)) {
      if (!OPTIONAL.includes(key)) fail(`missing ${key}`);
    } else if (!valid(card[key])) {
      fail(key);
    }
  }
}

// Control, bidirectional and invisible characters are written out, so that
// text cannot reorder or hide what a person is approving.
const HIDDEN =
  /[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u00ad\u034f\u061c\u115f\u1160\u180b-\u180f\u200b-\u200f\u2028-\u202e\u2060-\u206f\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufff8\p{Surrogate}\u{e0000}-\u{e0fff}]/gu;
const ENTITIES = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };

function plain(value) {
  return value
    .replace(HIDDEN, (c) => `\\u{${c.codePointAt(0).toString(16)}}`)
    .replace(/[&<>"']/g, (c) => ENTITIES[c]);
}

const button = (decision, label) =>
  `<button type="button" class="cc-button" data-decision="${decision}">${label}</button>`;

/** The intervention card as HTML. The challenge is not part of it. */
export function renderIntervention(card) {
  check(card, "chaperone.intervention-card/v1");
  const diff = card.dry_run_diff;
  return [
    `<article class="cc-card cc-risk-${card.risk_class}" aria-label="Approval needed">`,
    `<header><h2>Approval needed</h2><span class="cc-risk">${card.risk_class} risk</span></header>`,
    `<p class="cc-summary">${plain(card.summary)}</p>`,
    diff === undefined ? "" : `<pre class="cc-diff">${plain(diff)}</pre>`,
    `<dl><dt>Tool</dt><dd><code>${plain(card.tool)}</code></dd>`,
    `<dt>Expires</dt><dd><time datetime="${card.expires_at}">${card.expires_at}</time></dd></dl>`,
    `<p class="cc-status" role="status"></p>`,
    `<footer>`,
    button("approve-once", "Approve Once"),
    card.can_edit ? button("edit", "Edit") : "",
    button("deny", "Deny"),
    `</footer></article>`,
  ].join("");
}

const OUTCOMES = {
  completed: "Completed",
  "tool-error": "The tool reported an error",
  "not-dispatched": "Not run",
  uncertain: "Outcome unknown: check whether it took effect before trying again",
};

/** The result card as HTML. */
export function renderResult(card) {
  check(card, "chaperone.result-card/v1");
  return [
    `<article class="cc-card cc-outcome-${card.outcome}" aria-label="Result">`,
    `<header><h2>${OUTCOMES[card.outcome]}</h2></header>`,
    `<p class="cc-summary">${plain(card.summary)}</p>`,
    `<dl><dt>Receipt</dt><dd><code>${card.receipt_sha256}</code></dd></dl>`,
    `</article>`,
  ].join("");
}

/**
 * Shows an intervention in `element` and calls
 * `onDecision({ attempt_id, challenge, decision })` at most once. The challenge
 * stays in memory, never in the page. An expired card takes no decision. The
 * runtime still checks everything. Returns a function that closes the card.
 */
export function mountIntervention(element, card, onDecision, { now = Date.now } = {}) {
  if (typeof onDecision !== "function") throw new TypeError("onDecision must be a function");
  element.innerHTML = renderIntervention(card);
  const { attempt_id, challenge } = card;
  const expires = Date.parse(card.expires_at);
  const buttons = [...element.querySelectorAll("[data-decision]")];
  const status = element.querySelector(".cc-status");
  let open = true;
  let timer;
  const close = (why) => {
    open = false;
    clearTimeout(timer);
    for (const b of buttons) b.disabled = true;
    status.textContent = why;
  };
  // A timer cannot wait longer than this, so a far expiry takes several.
  const watch = () => {
    const left = expires - now();
    if (left <= 0) return close("This request has expired.");
    timer = setTimeout(watch, Math.min(left, 2 ** 31 - 1));
    timer?.unref?.();
  };
  watch();
  for (const b of buttons) {
    b.addEventListener("click", async () => {
      if (!open) return;
      if (now() >= expires) return close("This request has expired.");
      close("Sending your decision…");
      try {
        await onDecision({ attempt_id, challenge, decision: b.dataset.decision });
        status.textContent = "Decision sent.";
      } catch {
        // It may have arrived, so it is not offered again.
        status.textContent = "Could not confirm the decision. Check the attempt.";
      }
    });
  }
  return () => close("Closed.");
}
