"""Import normalized Revolut fixture pages into a local SQLite database."""

import argparse
from collections import defaultdict
from contextlib import closing
from decimal import (
    MAX_EMAX, MIN_EMIN, ROUND_HALF_EVEN, Context, Decimal, Inexact, InvalidOperation,
    Overflow, localcontext,
)
import json
from pathlib import Path
import sqlite3
import sys
from typing import NamedTuple

CONTRACTS = Path(__file__).resolve().parents[2] / "contracts"
sys.path.insert(0, str(CONTRACTS))
from fixture_schema import instant, valid

PAGE_SCHEMA = CONTRACTS / "zeocore-v1/revolut.transaction-page.schema.json"


class Conflict(ValueError):
    """Two observations disagree about the same transaction version."""


def canonical(data):
    return json.dumps(data, sort_keys=True, allow_nan=False, separators=(",", ":"))


def without_null_fields(value):
    if isinstance(value, dict):
        return {key: without_null_fields(item) for key, item in value.items() if item is not None}
    if isinstance(value, list):
        return [without_null_fields(item) for item in value]
    return value


class ImportResult(NamedTuple):
    checkpoint: str
    transactions: list

    def summary(self):
        amounts = defaultdict(list)
        for tx in self.transactions:
            if tx["state"] == "completed":
                for leg in tx["legs"]:
                    amounts[leg["currency"]].append(leg["amount"])
        totals = {}
        for currency, values in sorted(amounts.items()):
            widths = [value.lstrip("-").partition(".") for value in values]
            # Count carry digits as well as the largest whole and fractional widths.
            precision = (
                max(len(whole) for whole, _, _ in widths)
                + max(len(fraction) for _, _, fraction in widths)
                + len(str(len(values)))
            )
            # Nothing from the caller's context: its limits or traps could
            # turn a total into Infinity or a rounded value.
            exact = Context(
                prec=precision, rounding=ROUND_HALF_EVEN, Emin=MIN_EMIN, Emax=MAX_EMAX,
                capitals=1, clamp=0, flags=[], traps=[Inexact, InvalidOperation, Overflow],
            )
            with localcontext(exact):
                totals[currency] = format(sum(map(Decimal, values), Decimal(0)), "f")
        return {
            "transactions": [
                {key: tx[key] for key in ("id", "state", "updated_at")}
                for tx in self.transactions
            ],
            "completed_leg_totals": totals,
        }


def _record(db, transaction):
    body = without_null_fields(transaction)
    updated_at = body.pop("updated_at")
    key = (body["id"], *instant(updated_at))
    payload = canonical(body)
    seen = db.execute(
        "SELECT spelling, payload FROM versions WHERE id = ? AND whole = ? AND fraction = ?",
        key,
    ).fetchone()
    if seen is None:
        db.execute("INSERT INTO versions VALUES (?, ?, ?, ?, ?)", (*key, updated_at, payload))
        return
    spelling, previous = seen
    if previous != payload:
        raise Conflict(f"conflicting version of {body['id']}")
    if updated_at < spelling:
        db.execute(
            "UPDATE versions SET spelling = ? WHERE id = ? AND whole = ? AND fraction = ?",
            (updated_at, *key),
        )


def import_pages(database, pages):
    """Commit one nonempty batch of normalized pages and return the latest snapshot.

    The checkpoint is the greatest observed_at. The caller supplies pages and
    handles next_to within a listing. A failed batch leaves existing data intact.
    """
    schema = json.loads(PAGE_SCHEMA.read_text(encoding="utf-8"))
    with closing(sqlite3.connect(database)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("""CREATE TABLE IF NOT EXISTS versions (
            id TEXT NOT NULL, whole INTEGER NOT NULL, fraction TEXT NOT NULL,
            spelling TEXT NOT NULL, payload TEXT NOT NULL,
            PRIMARY KEY (id, whole, fraction)
        )""")
        db.execute("""CREATE TABLE IF NOT EXISTS checkpoint (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
            observed_at TEXT NOT NULL
        )""")
        row = db.execute("SELECT observed_at FROM checkpoint WHERE singleton = 1").fetchone()
        checkpoint = row[0] if row else None
        empty = True
        for number, page in enumerate(pages, 1):
            empty = False
            if not valid(page, schema, schema):
                raise ValueError(f"page {number} does not match the Revolut transaction-page schema")
            observed = page["observed_at"]
            if checkpoint is None or instant(observed) > instant(checkpoint):
                checkpoint = observed
            elif instant(observed) == instant(checkpoint):
                checkpoint = min(observed, checkpoint)
            for transaction in page["transactions"]:
                _record(db, transaction)
        if empty:
            raise ValueError("import requires at least one page")
        db.execute(
            """INSERT INTO checkpoint VALUES (1, ?)
            ON CONFLICT (singleton) DO UPDATE SET observed_at = excluded.observed_at""",
            (checkpoint,),
        )
        latest = {}
        for tx_id, spelling, payload in db.execute(
            "SELECT id, spelling, payload FROM versions ORDER BY id, whole DESC, fraction DESC"
        ):
            if tx_id not in latest:
                latest[tx_id] = dict(json.loads(payload), updated_at=spelling)
        transactions = sorted(
            latest.values(), key=lambda row: (instant(row["created_at"]), row["id"]), reverse=True
        )
        return ImportResult(checkpoint, transactions)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", required=True, help="SQLite database for one import stream")
    parser.add_argument("pages", type=Path, nargs="+", help="local normalized page JSON files")
    args = parser.parse_args()
    try:
        pages = (json.loads(path.read_text(encoding="utf-8")) for path in args.pages)
        result = import_pages(args.db, pages)
        print(json.dumps(result.summary(), indent=2))
    except (OSError, ValueError, sqlite3.Error) as error:
        parser.exit(1, f"import failed: {error}\n")


if __name__ == "__main__":
    main()
