from contextlib import closing
from copy import deepcopy
from decimal import Overflow, localcontext
from itertools import permutations
import json
from pathlib import Path
import sqlite3
from tempfile import TemporaryDirectory
import unittest

from importer import Conflict, import_pages

FIXTURES = Path(__file__).with_name("fixtures")


def load(name):
    return json.loads((FIXTURES / f"{name}.json").read_text(encoding="utf-8"))


def stored(db):
    with closing(sqlite3.connect(db)) as connection:
        return list(connection.iterdump())


class RevolutImportTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.db = self.directory / "revolut.sqlite3"
        self.pages = [load(f"page-{n}") for n in (1, 2, 3)]

    def test_fixture_orders_and_replay(self):
        expected = load("expected")
        for index, order in enumerate(permutations(self.pages)):
            with self.subTest(order=index):
                db = self.directory / f"replay-{index}.sqlite3"
                initial = import_pages(db, order)
                self.assertEqual(initial.summary(), expected)
                self.assertEqual(initial.checkpoint, "2026-03-04T09:00:00Z")
                snapshot = stored(db)
                self.assertEqual(import_pages(db, reversed(order)), initial)
                self.assertEqual(stored(db), snapshot)

    def test_totals_ignore_the_callers_decimal_context(self):
        result = import_pages(self.db, self.pages)
        with localcontext() as ctx:
            ctx.prec, ctx.Emax, ctx.Emin, ctx.clamp = 1, 1, -1, 1
            ctx.traps[Overflow] = False
            self.assertEqual(result.summary(), load("expected"))

    def test_conflict_rolls_back_even_against_a_superseded_version(self):
        original = import_pages(self.db, self.pages)
        snapshot = stored(self.db)
        newer = deepcopy(self.pages[-1])
        newer["observed_at"] = "2026-03-06T10:00:00Z"
        newer["transactions"][0]["updated_at"] = "2026-03-05T10:00:00Z"
        conflict = load("conflict-page")
        for order in [(newer, conflict), (conflict, newer)]:
            with self.assertRaisesRegex(Conflict, "tx-card"):
                import_pages(self.db, order)
            self.assertEqual(stored(self.db), snapshot)
        self.assertNotEqual(import_pages(self.db, [newer]).checkpoint, original.checkpoint)

    def test_offsets_fractional_precision_and_optional_nulls(self):
        page = deepcopy(self.pages[0])
        page["transactions"] = [page["transactions"][0]]
        older, later, equivalent = [deepcopy(page) for _ in range(3)]
        older["transactions"][0]["updated_at"] = "2026-03-02T10:00:00.0000000000000001Z"
        later["transactions"][0]["updated_at"] = "2026-03-02T10:00:00.0000000000000002Z"
        later["transactions"][0].pop("request_id", None)
        equivalent["transactions"][0]["updated_at"] = "2026-03-02T11:00:00.00000000000000020+01:00"
        equivalent["transactions"][0]["request_id"] = None
        result = import_pages(self.db, [equivalent, older, later])
        self.assertEqual(len(result.transactions), 1)
        self.assertEqual(
            result.transactions[0],
            {key: value for key, value in later["transactions"][0].items() if value is not None},
        )

    def test_validation_and_exact_decimal_totals(self):
        page = deepcopy(self.pages[0])
        tx = page["transactions"][0]
        tx["state"] = "completed"
        leg = tx["legs"][0]
        tx["legs"] = [
            dict(leg, amount="999999999999999999999999999999.90"),
            dict(leg, amount="0.11"),
        ]
        page["transactions"] = [tx]
        result = import_pages(self.db, [page])
        self.assertEqual(
            result.summary()["completed_leg_totals"],
            {leg["currency"]: "1000000000000000000000000000000.01"},
        )
        snapshot = stored(self.db)
        tx["legs"][0]["amount"] = 0.11
        page["observed_at"] = "2026-03-06T10:00:00Z"
        with self.assertRaisesRegex(ValueError, "transaction-page schema"):
            import_pages(self.db, [page])
        self.assertEqual(stored(self.db), snapshot)
