from pathlib import Path
import tempfile
import unittest

import ledger


class Ledger(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.db = Path(folder.name) / "publish.db"
        self.content = ledger.digest("x_post", {"text": "hi"}, [b"image"])

    def test_an_unanswered_claim_is_unknown_until_settled(self):
        self.assertIsNone(ledger.claim(self.db, "k1", self.content))
        self.assertEqual(ledger.claim(self.db, "k1", self.content)["state"], "unknown")
        ledger.main(["--db", str(self.db), "settle", "k1", "published", "--remote-id", "9"])
        self.assertEqual(ledger.claim(self.db, "k1", self.content),
                         {"state": "published", "remote_id": "9"})

    def test_a_definite_outcome_is_returned_and_never_replaced(self):
        ledger.claim(self.db, "k1", self.content)
        ledger.record(self.db, "k1", {"state": "failed", "reason": "refused"})
        self.assertEqual(ledger.claim(self.db, "k1", self.content)["reason"], "refused")
        with self.assertRaises(ValueError):
            ledger.record(self.db, "k1", {"state": "published"})
        ledger.release(self.db, "k1")
        self.assertIsNotNone(ledger.claim(self.db, "k1", self.content))

    def test_a_key_stands_for_one_content(self):
        ledger.claim(self.db, "k1", self.content)
        other = ledger.digest("x_post", {"text": "hi"}, [b"other image"])
        self.assertEqual(ledger.claim(self.db, "k1", other)["reason"], "key_used_for_other_content")

    def test_status_reads_without_claiming(self):
        self.assertEqual(ledger.status(self.db, "k1"), {"state": "not_started"})
        self.assertIsNone(ledger.claim(self.db, "k1", self.content))
        self.assertEqual(ledger.status(self.db, "k1")["state"], "unknown")
        ledger.record(self.db, "k1", {"state": "failed", "reason": "refused"})
        self.assertEqual(ledger.status(self.db, "k1")["state"], "failed")

    def test_a_released_claim_can_be_sent_again(self):
        ledger.claim(self.db, "k1", self.content)
        ledger.release(self.db, "k1")
        self.assertIsNone(ledger.claim(self.db, "k1", self.content))

    def test_bad_keys_and_unknown_outcomes_are_not_stored(self):
        self.assertEqual(ledger.claim(self.db, "a b", self.content)["state"], "failed")
        with self.assertRaises(ValueError):
            ledger.record(self.db, "k1", {"state": "unknown"})


if __name__ == "__main__":
    unittest.main()
