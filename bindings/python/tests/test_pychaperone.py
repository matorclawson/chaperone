import pathlib
import unittest

import pychaperone

ROOT = pathlib.Path(__file__).resolve().parents[3]


class Bindings(unittest.TestCase):
    def test_scrub(self):
        self.assertEqual(pychaperone.scrub("password=hunter2"), "password=[REDACTED:secret]")
        self.assertLessEqual(len(pychaperone.scrub("é" * 100, 41).encode()), 41)

    def test_policy(self):
        pychaperone.check_policy(ROOT / "examples" / "chaperone.yaml")
        with self.assertRaises(pychaperone.ChaperoneError):
            pychaperone.check_policy(ROOT / "README.md")

    def test_receipts(self):
        fixture = ROOT / "contracts" / "chaperone-v1" / "fixtures" / "receipts.jsonl"
        self.assertEqual(pychaperone.verify_receipts(fixture).count, 3)
        with self.assertRaises(pychaperone.ChaperoneError):
            pychaperone.verify_receipts(ROOT / "README.md")

    def test_missing_binary_raises(self):
        with self.assertRaises(pychaperone.ChaperoneError):
            pychaperone.scrub("password=hunter2", binary="/nonexistent")


if __name__ == "__main__":
    unittest.main()
