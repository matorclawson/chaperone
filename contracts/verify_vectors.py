"""Check the fixtures against their schemas and the Revolut merge rule.

Covers only the JSON Schema keywords these schemas use and fails on any other,
so nothing is skipped silently. `format` is checked for date-time, date, uuid.
"""

import decimal
import itertools
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "contracts"))
from fixture_schema import instant, valid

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
