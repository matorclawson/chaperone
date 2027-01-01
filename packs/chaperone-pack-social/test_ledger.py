import contextlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import ledger


class Ledger(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.db = Path(folder.name) / "publish.db"
        self.content = ledger.digest("x_post", {"text": "hi"}, [b"image"])

    def claim(self, content=None):
        with ledger.own(self.db, "k1") as post:
            return post.claim(content or self.content)

    def settle(self):
        ledger.main(["--db", str(self.db), "settle", "k1", "published", "--remote-id", "9"])

    def test_an_unanswered_claim_is_unknown_until_settled(self):
        self.assertIsNone(self.claim())
        self.assertEqual(self.claim()["state"], "unknown")
        self.settle()
        self.assertEqual(self.claim(), {"state": "published", "remote_id": "9"})

    def test_a_key_being_sent_cannot_be_settled_or_taken(self):
        with ledger.own(self.db, "k1") as post:
            post.claim(self.content)
            with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
                self.settle()
            with self.assertRaises(ledger.Busy), ledger.own(self.db, "k1"):
                pass
            post.record({"state": "failed", "reason": "refused"})
        self.assertEqual(self.claim()["reason"], "refused")

    def test_another_name_for_the_ledger_takes_the_same_lock(self):
        alias = self.db.with_name("alias.db")
        alias.symlink_to(self.db)
        # Before the ledger exists, and after.
        for _ in range(2):
            with ledger.own(self.db, "k1") as post:
                post.claim(self.content)
                with self.assertRaises(ledger.Busy), ledger.own(alias, "k1"):
                    pass

    def test_a_hard_linked_ledger_is_refused(self):
        self.claim()
        os.link(self.db, self.db.with_name("hard.db"))
        for name in ("publish.db", "hard.db"):
            with self.assertRaises(ValueError), ledger.own(self.db.with_name(name), "k1"):
                pass

    def test_the_claim_of_a_process_that_died_can_be_settled(self):
        script = ("import os, sys, ledger\n"
                  "with ledger.own(sys.argv[1], 'k1') as post:\n"
                  "    post.claim(sys.argv[2])\n"
                  "    os._exit(1)\n")
        subprocess.run([sys.executable, "-B", "-c", script, str(self.db), self.content],
                       cwd=Path(__file__).parent, check=False)
        self.assertEqual(ledger.status(self.db, "k1")["state"], "unknown")
        self.settle()
        self.assertEqual(ledger.status(self.db, "k1")["state"], "published")

    def test_a_definite_outcome_is_returned_and_never_replaced(self):
        with ledger.own(self.db, "k1") as post:
            post.claim(self.content)
            post.record({"state": "failed", "reason": "refused"})
            with self.assertRaises(ValueError):
                post.record({"state": "published"})
            post.release()
        self.assertEqual(self.claim()["reason"], "refused")

    def test_a_key_stands_for_one_content(self):
        self.claim()
        other = ledger.digest("x_post", {"text": "hi"}, [b"other image"])
        self.assertEqual(self.claim(other), {"state": "unknown",
                                             "reason": "key_used_for_other_content"})

    def test_a_released_claim_can_be_sent_again(self):
        with ledger.own(self.db, "k1") as post:
            post.claim(self.content)
            post.release()
        self.assertIsNone(self.claim())

    def test_status_reads_without_claiming(self):
        self.assertEqual(ledger.status(self.db, "k1"), {"state": "not_started"})
        self.assertIsNone(self.claim())

    def test_bad_keys_and_unknown_outcomes_are_not_stored(self):
        with self.assertRaises(ValueError), ledger.own(self.db, "a b"):
            pass
        with ledger.own(self.db, "k1") as post:
            with self.assertRaises(ValueError):
                post.record({"state": "unknown"})

    def settle_refused(self, *args):
        """The exit status and message of a `settle` that is refused."""
        errors = io.StringIO()
        with self.assertRaises(SystemExit) as stopped, contextlib.redirect_stderr(errors):
            ledger.main(["--db", str(self.db), "settle", *args])
        return stopped.exception.code, errors.getvalue()

    def test_settling_as_failed_keeps_the_key_from_being_sent_again(self):
        self.claim()
        ledger.main(["--db", str(self.db), "settle", "k1", "failed"])
        self.assertEqual(self.claim(), {"state": "failed", "reason": "settled_by_operator"})

    def test_published_cannot_be_settled_without_the_remote_id(self):
        self.claim()
        code, errors = self.settle_refused("k1", "published")
        self.assertEqual(code, 2)
        self.assertIn("published needs --remote-id", errors)
        self.assertEqual(ledger.status(self.db, "k1")["state"], "unknown")

    def test_only_an_open_claim_can_be_settled(self):
        # A key nobody claimed, then one that already has its outcome.
        code, errors = self.settle_refused("k1", "failed")
        self.assertEqual((code, errors), (1, "no open claim for this key\n"))
        self.assertEqual(ledger.status(self.db, "k1"), {"state": "not_started"})
        self.claim()
        self.settle()
        code, errors = self.settle_refused("k1", "failed")
        self.assertEqual((code, errors), (1, "no open claim for this key\n"))
        self.assertEqual(ledger.status(self.db, "k1"), {"state": "published", "remote_id": "9"})


if __name__ == "__main__":
    unittest.main()
