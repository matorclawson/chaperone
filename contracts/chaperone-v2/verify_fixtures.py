"""Independently verify Chaperone's draft v2 receipts and card fixtures."""

import hashlib
import json
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource


ROOT = Path(__file__).resolve().parent
IDENTITY_FIELDS = ("tool", "input_sha256", "idempotency_key")
RESULTS = {"completed", "tool-error", "not-dispatched", "uncertain"}
NEXT_OUTCOMES = {
    None: {"awaiting-confirmation", "denied", "dry-run", "authorized"},
    "awaiting-confirmation": {"denied", "authorized"},
    "authorized": RESULTS,
}
CONTROL_ESCAPES = {code: f"\\u{code:04x}" for code in range(0x20)}
STRING_ESCAPES = {**CONTROL_ESCAPES, ord('"'): '\\"', ord("\\"): "\\\\"}


def canonical(record):
    """Encode the flat receipt object using the documented v1/v2 rules."""
    def value(text):
        if text is None:
            return "null"
        if isinstance(text, str):
            return '"' + text.translate(STRING_ESCAPES) + '"'
        return str(text)

    return ("{" + ",".join(f"{value(key)}:{value(record[key])}" for key in sorted(record)) + "}").encode()


def replay(data, validator):
    if not data or not data.endswith(b"\n"):
        raise ValueError("receipt fixture must end with LF")
    previous_hash = "0" * 64
    receipts = {}
    attempts = {}
    for seq, raw in enumerate(data[:-1].split(b"\n")):
        record = json.loads(raw)
        validator.validate(record)
        if canonical(record) != raw:
            raise ValueError(f"line {seq + 1}: receipt is not canonical")
        if record["seq"] != seq or record["prev_sha256"] != previous_hash:
            raise ValueError(f"line {seq + 1}: broken receipt chain")
        payload = {key: value for key, value in record.items() if key != "receipt_sha256"}
        previous_hash = hashlib.sha256(canonical(payload)).hexdigest()
        if record["receipt_sha256"] != previous_hash:
            raise ValueError(f"line {seq + 1}: incorrect receipt hash")
        previous = attempts.get(record["attempt_id"])
        validate_transition(previous, record)
        attempts[record["attempt_id"]] = record
        receipts[previous_hash] = record
    return receipts, attempts


def validate_transition(previous, record):
    outcome = previous["outcome"] if previous else None
    if record["outcome"] not in NEXT_OUTCOMES.get(outcome, ()):
        raise ValueError(f"seq {record['seq']}: invalid attempt transition")
    if previous and any(record[key] != previous[key] for key in IDENTITY_FIELDS):
        raise ValueError(f"seq {record['seq']}: attempt identity changed")
    if record["phase"] == "result" and record["intent_seq"] != previous["seq"]:
        raise ValueError(f"seq {record['seq']}: result references the wrong intent")


def verify_cards(cards, validator, receipts):
    confirmation_gates = {
        record["attempt_id"]: record for record in receipts.values()
        if record["outcome"] == "awaiting-confirmation"
    }
    if [card.get("schema") for card in cards] != [
        "chaperone.intervention-card/v1", "chaperone.result-card/v1"
    ]:
        raise ValueError("expected one intervention and one result card fixture")

    intervention, result = cards
    validator.validate(intervention)
    validator.validate(result)
    gate = confirmation_gates.get(intervention["attempt_id"])
    if not gate or any(intervention[key] != gate[key] for key in ("tool", "idempotency_key")):
        raise ValueError("intervention does not match a confirmation gate")
    if intervention["expires_at"] <= gate["timestamp"]:
        raise ValueError("intervention expires before or at its confirmation gate")

    terminal = receipts.get(result["receipt_sha256"])
    if not terminal or terminal["phase"] != "result" or any(
        result[key] != terminal[key] for key in ("attempt_id", "outcome")
    ):
        raise ValueError("result card does not match a terminal receipt")


def main():
    receipt_schema = json.loads((ROOT / "side-effect-receipt-v2.schema.json").read_bytes())
    card_schema = json.loads((ROOT / "approval-cards.schema.json").read_bytes())
    for schema in (receipt_schema, card_schema):
        Draft202012Validator.check_schema(schema)
    registry = Registry().with_resource(receipt_schema["$id"], Resource.from_contents(receipt_schema))
    formats = FormatChecker()
    receipts, attempts = replay(
        (ROOT / "fixtures/interleaved.jsonl").read_bytes(),
        Draft202012Validator(receipt_schema, format_checker=formats),
    )
    cards = json.loads((ROOT / "fixtures/cards.json").read_bytes())
    verify_cards(cards, Draft202012Validator(card_schema, registry=registry, format_checker=formats), receipts)

    expected = ["uncertain", "completed", "denied", "authorized"]
    actual = [record["outcome"] for record in attempts.values()]
    if len(receipts) != 7 or actual != expected:
        raise ValueError("fixture did not produce the expected attempt outcomes")
    first, second = list(attempts.values())[:2]
    if first["idempotency_key"] != second["idempotency_key"]:
        raise ValueError("fixture must exercise a repeated idempotency key")
    print("v2 fixture: 7 receipts, 4 attempts, 2 cards, 1 unresolved intent")


if __name__ == "__main__":
    main()
