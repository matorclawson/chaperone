"""Independently verify Chaperone's draft v2 receipts and card fixtures.

Standard library only. The schema check covers the keywords these two schemas
use and fails on any other, so nothing is skipped silently.
"""

import datetime
import hashlib
import json
from pathlib import Path
import re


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
RECEIPT_SCHEMA = "side-effect-receipt-v2.schema.json"
CARD_SCHEMA = "approval-cards.schema.json"
ANNOTATIONS = {"$schema", "$id", "$defs", "title", "description"}
TYPES = {"object": dict, "string": str, "boolean": bool, "null": type(None), "integer": int}


def load_schema(name):
    return json.loads((ROOT / name).read_bytes())


def valid(value, schema, document):
    """Whether value satisfies schema, a part of the schema file `document`."""
    for key, rule in schema.items():
        if key in ANNOTATIONS:
            continue
        if key == "$ref":
            name, pointer = rule.split("#/")
            target = load_schema(name) if name else document
            part = target
            for step in pointer.split("/"):
                part = part[step]
            ok = valid(value, part, target)
        elif key == "type":
            ok = type(value) is TYPES[rule]
        elif key == "const":
            ok = type(value) is type(rule) and value == rule
        elif key == "enum":
            ok = any(type(value) is type(item) and value == item for item in rule)
        elif key in ("anyOf", "oneOf"):
            hits = sum(valid(value, item, document) for item in rule)
            ok = hits >= 1 if key == "anyOf" else hits == 1
        elif key == "not":
            ok = not valid(value, rule, document)
        elif key == "required":
            ok = not isinstance(value, dict) or all(name in value for name in rule)
        elif key == "properties":
            ok = not isinstance(value, dict) or all(
                valid(value[name], item, document) for name, item in rule.items() if name in value)
        elif key == "additionalProperties" and rule is False:
            ok = not isinstance(value, dict) or set(value) <= set(schema["properties"])
        elif key == "minLength":
            ok = not isinstance(value, str) or len(value) >= rule
        elif key == "maxLength":
            ok = not isinstance(value, str) or len(value) <= rule
        elif key == "minimum":
            ok = type(value) is not int or value >= rule
        elif key == "pattern":
            ok = not isinstance(value, str) or re.search(rule, value) is not None
        elif key == "format" and rule == "date-time":
            ok = not isinstance(value, str) or is_instant(value)
        else:
            raise SystemExit(f"unsupported schema keyword: {key}")
        if not ok:
            return False
    return True


def is_instant(text):
    try:
        return datetime.datetime.fromisoformat(text.replace("Z", "+00:00")).tzinfo is not None
    except ValueError:
        return False


def validate(value, name):
    schema = load_schema(name)
    if not valid(value, schema, schema):
        raise ValueError(f"does not match {name}")


def canonical(record):
    """Encode the flat receipt object using the documented v1/v2 rules."""
    def value(text):
        if text is None:
            return "null"
        if isinstance(text, str):
            return '"' + text.translate(STRING_ESCAPES) + '"'
        return str(text)

    return ("{" + ",".join(f"{value(key)}:{value(record[key])}" for key in sorted(record)) + "}").encode()


def replay(data):
    if not data or not data.endswith(b"\n"):
        raise ValueError("receipt fixture must end with LF")
    previous_hash = "0" * 64
    receipts = {}
    attempts = {}
    for seq, raw in enumerate(data[:-1].split(b"\n")):
        record = json.loads(raw)
        validate(record, RECEIPT_SCHEMA)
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


def verify_cards(cards, receipts):
    confirmation_gates = {
        record["attempt_id"]: record for record in receipts.values()
        if record["outcome"] == "awaiting-confirmation"
    }
    if [card.get("schema") for card in cards] != [
        "chaperone.intervention-card/v1", "chaperone.result-card/v1"
    ]:
        raise ValueError("expected one intervention and one result card fixture")

    intervention, result = cards
    validate(intervention, CARD_SCHEMA)
    validate(result, CARD_SCHEMA)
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


def rehashed(records):
    """Records as a correctly chained log, so only the rule under test is broken."""
    previous = "0" * 64
    lines = []
    for seq, record in enumerate(records):
        payload = {key: value for key, value in record.items() if key != "receipt_sha256"}
        payload.update(seq=seq, prev_sha256=previous)
        previous = hashlib.sha256(canonical(payload)).hexdigest()
        lines.append(canonical({**payload, "receipt_sha256": previous}) + b"\n")
    return b"".join(lines)


def must_reject(label, check, *args):
    try:
        check(*args)
    except ValueError:
        return
    raise AssertionError(f"accepted a broken input: {label}")


def check_alternate_outcomes(records):
    completed = next(record for record in records if record["outcome"] == "completed")
    intent = records[completed["intent_seq"]]
    confirmation = {
        **intent, "phase": "gate", "outcome": "awaiting-confirmation",
        "policy_decision": "require-confirmation",
    }
    denied = {**confirmation, "outcome": "denied", "policy_decision": "deny"}
    dry_run = {**confirmation, "outcome": "dry-run", "policy_decision": "dry-run"}
    tool_error = {**completed, "outcome": "tool-error", "intent_seq": 1}
    not_dispatched = {
        **completed, "outcome": "not-dispatched", "intent_seq": 0, "output_sha256": None,
    }

    for expected, log in (
        ("denied", [denied]),
        ("dry-run", [dry_run]),
        ("tool-error", [confirmation, intent, tool_error]),
        ("not-dispatched", [intent, not_dispatched]),
    ):
        _, attempts = replay(rehashed(log))
        actual = {attempt_id: record["outcome"] for attempt_id, record in attempts.items()}
        if actual != {intent["attempt_id"]: expected}:
            raise ValueError(f"alternate log did not produce the expected outcome: {expected}")

    must_reject("intent after dry run", replay, rehashed([dry_run, intent]))
    must_reject("tool error without output", replay, rehashed([
        confirmation, intent, {**tool_error, "output_sha256": None},
    ]))
    must_reject("not dispatched with output", replay, rehashed([
        intent, {**not_dispatched, "output_sha256": completed["output_sha256"]},
    ]))


def check_rejections(data, cards, receipts):
    records = [json.loads(line) for line in data.splitlines()]
    if rehashed(records) != data:
        raise ValueError("rehashing the fixture must reproduce it")
    result = next(record for record in records if record["outcome"] == "completed")
    at = records.index(result)

    def changed(index, **values):
        copy = [dict(record) for record in records]
        copy[index].update(values)
        return rehashed(copy)

    broken = {
        "edited bytes": data.replace(b"bench_echo", b"bench_ecno", 1),
        "no final LF": data[:-1],
        "spaces": data.replace(b":", b": ", 1),
        "extra field": changed(0, note="x"),
        "boolean for integer": changed(0, duration_ms=False),
        "impossible date": changed(0, timestamp="2026-13-01T00:00:00Z"),
        "completed without output": changed(at, output_sha256=None),
        "wrong intent": changed(at, intent_seq=0),
        "tool changed mid-attempt": changed(at, tool="other"),
        "second result": rehashed([*records, result]),
        "result without intent": rehashed([result]),
    }
    for label, bad in broken.items():
        must_reject(label, replay, bad)

    intervention, card = cards
    bad_cards = {
        "unknown card field": [{**intervention, "extra": "x"}, card],
        "short challenge": [{**intervention, "challenge": "x"}, card],
        "bad attempt id": [{**intervention, "attempt_id": "x"}, card],
        "other outcome": [intervention, {**card, "outcome": "uncertain"}],
        "intent hash": [intervention, {**card, "receipt_sha256": records[0]["receipt_sha256"]}],
    }
    for label, bad in bad_cards.items():
        must_reject(label, verify_cards, bad, receipts)
    return len(broken) + len(bad_cards)


def main():
    data = (ROOT / "fixtures/interleaved.jsonl").read_bytes()
    receipts, attempts = replay(data)
    cards = json.loads((ROOT / "fixtures/cards.json").read_bytes())
    verify_cards(cards, receipts)
    check_alternate_outcomes(list(receipts.values()))
    rejected = check_rejections(data, cards, receipts)

    expected = ["uncertain", "completed", "denied", "authorized"]
    actual = [record["outcome"] for record in attempts.values()]
    if len(receipts) != 7 or actual != expected:
        raise ValueError("fixture did not produce the expected attempt outcomes")
    first, second = list(attempts.values())[:2]
    if first["idempotency_key"] != second["idempotency_key"]:
        raise ValueError("fixture must exercise a repeated idempotency key")
    print(f"v2 fixture: 7 receipts, 4 attempts, 2 cards, 1 unresolved intent, {rejected} rejections")
    print("v2 alternate outcome checks passed")


if __name__ == "__main__":
    main()
