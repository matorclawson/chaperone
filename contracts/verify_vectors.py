"""Check the fixtures against their schemas and the Revolut merge rule.

Covers only the JSON Schema keywords these schemas use and fails on any other,
so nothing is skipped silently. `format` is checked for date-time, date, uuid.
"""

import datetime
import decimal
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
            ok = value in rule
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
            ok = not isinstance(value, (int, float)) or (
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
    parse = {"date-time": lambda v: datetime.datetime.strptime(v, "%Y-%m-%dT%H:%M:%SZ"),
             "date": datetime.date.fromisoformat, "uuid": uuid.UUID}[kind]
    try:
        parse(value)
        return True
    except ValueError:
        return False


def load(path):
    return json.loads((ROOT / path).read_text())


def check(document, schema_path):
    schema = load(schema_path)
    assert valid(document, schema, schema), f"does not match {schema_path}"


def merge(pages):
    """Key by id; the observation with the later updated_at wins."""
    seen = {}
    for page in pages:
        for tx in page["transactions"]:
            if tx["id"] not in seen or tx["updated_at"] > seen[tx["id"]]["updated_at"]:
                seen[tx["id"]] = tx
    return sorted(seen.values(), key=lambda t: t["created_at"], reverse=True)


def main():
    zeocore = "contracts/zeocore-v1/"
    pack = "packs/chaperone-pack-revolut/fixtures/"
    for account in load(pack + "accounts.json"):
        check(account, zeocore + "revolut.account.schema.json")
    pages = [load(pack + f"page-{n}.json") for n in (1, 2, 3)]
    for page in pages:
        check(page, zeocore + "revolut.transaction-page.schema.json")

    expected = load(pack + "expected.json")
    for order in (pages, pages[::-1], pages + pages):
        merged = merge(order)
        got = [{k: t[k] for k in ("id", "state", "updated_at")} for t in merged]
        assert got == expected["transactions"], "merge result differs"
    totals = {}
    for tx in merged:
        if tx["state"] == "completed":
            for leg in tx["legs"]:
                totals[leg["currency"]] = totals.get(leg["currency"], 0) + decimal.Decimal(leg["amount"])
    assert {k: str(v) for k, v in totals.items()} == expected["completed_leg_totals"]

    cards = "contracts/chaperone-v1/fixtures/cards/"
    check(load(cards + "intervention-approval.json"), zeocore + "ui.intervention-card.schema.json")
    check(load(cards + "result-card.json"), zeocore + "ui.result-card.schema.json")
    print("card and Revolut vectors: OK")


if __name__ == "__main__":
    main()
