"""Check the fixtures against their schemas and the Revolut merge rule.

Covers only the JSON Schema keywords these schemas use and fails on any other,
so nothing is skipped silently. `format` is checked for date-time, date, uuid.
"""

import datetime
import decimal
import itertools
import json
import pathlib
import re
import uuid

ROOT = pathlib.Path(__file__).resolve().parent.parent
ANNOTATIONS = {"$schema", "$id", "$defs", "title", "description", "default", "discriminator"}
TYPES = {"object": dict, "array": list, "string": str, "boolean": bool, "null": type(None),
         "integer": int, "number": (int, float)}


def valid(value, schema, top):
    for key, rule in schema.items():
        if key in ANNOTATIONS or key.startswith("x-") or key in ("then", "else"):
            continue
        if key == "$ref":
            ok = valid(value, top["$defs"][rule.rsplit("/", 1)[1]], top)
        elif key == "type":
            ok = isinstance(value, TYPES[rule]) and not (isinstance(value, bool) and rule != "boolean")
        elif key == "const":
            ok = value == rule and type(value) is type(rule)
        elif key == "enum":
            ok = any(value == r and type(value) is type(r) for r in rule)
        elif key in ("anyOf", "oneOf"):
            hits = sum(valid(value, s, top) for s in rule)
            ok = hits >= 1 if key == "anyOf" else hits == 1
        elif key == "allOf":
            ok = all(valid(value, s, top) for s in rule)
        elif key == "if":
            branch = "then" if valid(value, rule, top) else "else"
            ok = valid(value, schema.get(branch, {}), top)
        elif key == "not":
            ok = not valid(value, rule, top)
        elif key == "required":
            ok = not isinstance(value, dict) or all(k in value for k in rule)
        elif key == "dependentRequired":
            ok = not isinstance(value, dict) or all(
                k in value for name, needs in rule.items() if name in value for k in needs)
        elif key == "properties":
            ok = not isinstance(value, dict) or all(
                valid(value[k], s, top) for k, s in rule.items() if k in value)
        elif key == "additionalProperties" and rule is False:
            ok = not isinstance(value, dict) or set(value) <= set(schema.get("properties", {}))
        elif key == "items":
            ok = not isinstance(value, list) or all(valid(v, rule, top) for v in value)
        elif key in ("minItems", "maxItems"):
            ok = not isinstance(value, list) or (
                len(value) >= rule if key == "minItems" else len(value) <= rule)
        elif key in ("minLength", "maxLength"):
            ok = not isinstance(value, str) or (
                len(value) >= rule if key == "minLength" else len(value) <= rule)
        elif key in ("minimum", "maximum"):
            ok = isinstance(value, bool) or not isinstance(value, (int, float)) or (
                value >= rule if key == "minimum" else value <= rule)
        elif key == "pattern":
            ok = not isinstance(value, str) or re.search(rule, value) is not None
        elif key == "format":
            ok = not isinstance(value, str) or well_formed(value, rule)
        else:
            raise SystemExit(f"unsupported schema keyword: {key}")
        if not ok:
            return False
    return True


def well_formed(value, kind):
    parse = {"date-time": instant,
             "date": datetime.date.fromisoformat, "uuid": uuid.UUID}[kind]
    try:
        parse(value)
        return True
    except ValueError:
        return False


def instant(text):
    """An RFC 3339 date-time as a value to compare: the second and the fraction
    apart, because datetime drops digits after the sixth."""
    parts = re.fullmatch(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(\.\d+)?(Z|[+-]\d\d:\d\d)", text)
    if parts is None:
        raise ValueError(text)
    second, fraction, offset = parts.groups()
    whole = datetime.datetime.fromisoformat(second + ("+00:00" if offset == "Z" else offset))
    return whole, decimal.Decimal("0" + (fraction or ""))


def load(path):
    return json.loads((ROOT / path).read_text())


def check(document, schema_path):
    schema = load(schema_path)
    assert valid(document, schema, schema), f"does not match {schema_path}"


class Conflict(Exception):
    """Two observations disagree about one version of a transaction."""


def content(tx):
    """What a version says, ignoring how absent values and its time are written."""
    def strip(value):
        if isinstance(value, dict):
            return {k: strip(v) for k, v in value.items() if v is not None}
        return [strip(v) for v in value] if isinstance(value, list) else value
    return strip({k: v for k, v in tx.items() if k != "updated_at"})


def merge(pages):
    """Key by id; the later updated_at wins. Times are compared as instants.
    Every version is checked, so a conflict is found in any arrival order. Of
    several spellings of one updated_at, the first as a string is kept."""
    versions = {}
    for page in pages:
        for tx in page["transactions"]:
            key = (tx["id"], instant(tx["updated_at"]))
            seen = versions.setdefault(key, tx)
            if content(seen) != content(tx):
                raise Conflict(tx["id"])
            if tx["updated_at"] < seen["updated_at"]:
                versions[key] = tx
    latest = {}
    for (tx_id, updated), tx in sorted(versions.items(), key=lambda item: item[0]):
        latest[tx_id] = tx
    return sorted(latest.values(),
                  key=lambda t: (instant(t["created_at"]), t["id"]), reverse=True)


def check_times():
    """Times that differ past microseconds, and one time written two ways."""
    def merged(first, second):
        pages = [{"transactions": [{"id": "t", "created_at": "2026-01-01T00:00:00Z",
                                    "updated_at": at, "state": state}]}
                 for at, state in (first, second)]
        results = [merge(order)[0] for order in (pages, pages[::-1])]
        assert results[0] == results[1], "the result depends on arrival order"
        return results[0]

    later = merged(("2026-01-01T10:00:00.0000002Z", "completed"),
                   ("2026-01-01T10:00:00.0000001Z", "pending"))
    assert later["state"] == "completed", "the later time must win"
    same = merged(("2026-01-01T11:00:00+01:00", "pending"),
                  ("2026-01-01T10:00:00.000Z", "pending"))
    assert same["updated_at"] == "2026-01-01T10:00:00.000Z", "wrong spelling kept"


def main():
    check_times()
    zeocore = "contracts/zeocore-v1/"
    pack = "packs/chaperone-pack-revolut/fixtures/"
    for account in load(pack + "accounts.json"):
        check(account, zeocore + "revolut.account.schema.json")
    pages = [load(pack + f"page-{n}.json") for n in (1, 2, 3)]
    for page in pages:
        check(page, zeocore + "revolut.transaction-page.schema.json")

    expected = load(pack + "expected.json")
    for order in [*itertools.permutations(pages), pages + pages]:
        merged = merge(order)
        got = [{k: t[k] for k in ("id", "state", "updated_at")} for t in merged]
        assert got == expected["transactions"], "merge result differs"
    totals = {}
    for tx in merged:
        if tx["state"] == "completed":
            for leg in tx["legs"]:
                totals[leg["currency"]] = totals.get(leg["currency"], 0) + decimal.Decimal(leg["amount"])
    assert {k: str(v) for k, v in totals.items()} == expected["completed_leg_totals"]

    conflict = load(pack + "conflict-page.json")
    check(conflict, zeocore + "revolut.transaction-page.schema.json")
    for order in itertools.permutations([*pages, conflict]):
        try:
            merge(order)
        except Conflict as found:
            assert str(found) == "tx-card"
        else:
            raise AssertionError("conflicting versions were merged")

    cards = "contracts/chaperone-v1/fixtures/cards/"
    check(load(cards + "intervention-approval.json"), zeocore + "ui.intervention-card.schema.json")
    check(load(cards + "result-card.json"), zeocore + "ui.result-card.schema.json")
    print("card and Revolut vectors: OK")


if __name__ == "__main__":
    main()
