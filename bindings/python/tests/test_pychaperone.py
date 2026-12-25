import os
import pathlib
import signal
import tempfile
import unittest
from unittest import mock

import pychaperone

ROOT = pathlib.Path(__file__).resolve().parents[3]


class Bindings(unittest.TestCase):
    def test_scrub(self):
        self.assertEqual(pychaperone.scrub("password=hunter2"), "password=[REDACTED:secret]")
        self.assertLessEqual(len(pychaperone.scrub("é" * 100, 41).encode()), 41)

    def setUp(self):
        # The gate keeps its cap counts under HOME.
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        env = mock.patch.dict(os.environ, {"HOME": home.name})
        env.start()
        self.addCleanup(env.stop)

    def test_policy(self):
        pychaperone.check_policy(ROOT / "examples" / "chaperone.yaml")
        with self.assertRaises(pychaperone.ChaperoneError):
            pychaperone.check_policy(ROOT / "README.md")

    def test_receipts(self):
        fixture = ROOT / "contracts" / "chaperone-v1" / "fixtures" / "receipts.jsonl"
        self.assertEqual(pychaperone.verify_receipts(fixture).count, 3)
        with self.assertRaises(pychaperone.ChaperoneError):
            pychaperone.verify_receipts(ROOT / "README.md")

    def test_harden(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = pathlib.Path(folder).resolve()
            policy = folder / "chaperone.yaml"
            policy.write_text(
                "version: 1\nlimits:\n  max_repeats: 2\ntools:\n"
                "  send:\n    mode: allow-write\n  drop:\n    mode: deny\n"
                "  big:\n    mode: allow-write\n    max_output_bytes: 200\n"
            )
            log = folder / "receipts.jsonl"
            ran = []

            def hardened(function):
                return pychaperone.harden(policy=policy, receipts=log)(function)

            @hardened
            def send(to, *rest, note="", **more):
                ran.append((to, rest, note, more))
                if to == "fail":
                    raise ValueError("password=hunter2")
                return {"to": to, "password": "hunter2", "sent": [1, True, None]}

            @hardened
            def drop():
                ran.append("drop")

            @hardened
            def big():
                return "word " * 500

            expected = {"to": "a", "password": "[REDACTED:secret]", "sent": [1, True, None]}
            self.assertEqual(send("a", 2, note="n", extra=3), expected)
            self.assertEqual(ran, [("a", (2,), "n", {"extra": 3})])
            with self.assertRaises(pychaperone.ToolError) as raised:
                send("fail")
            self.assertNotIn("hunter2", str(raised.exception))
            with self.assertRaises(pychaperone.Refused):
                drop()
            self.assertIn("truncated", big())
            with self.assertRaises(pychaperone.ChaperoneError):
                send(object())
            send("b")
            send("b")
            with self.assertRaises(pychaperone.Refused):
                send("b")
            self.assertEqual(len(ran), 4)

            # A value that cannot be sent is the function's failure, and the
            # gate lives on.
            values = ["\udcff", object(), float("nan"), "fine"]

            @pychaperone.harden("send", policy=policy, receipts=log)
            def odd(n):
                return values[n]

            for n in range(3):
                with self.assertRaises(pychaperone.ToolError):
                    odd(n)
            self.assertEqual(odd(3), "fine")

            # Deeper than the gate reads, either way, does not stop it.
            deep = "x"
            for _ in range(80):
                deep = [deep]

            @pychaperone.harden("send", policy=policy, receipts=log)
            def nest(value=None):
                return deep

            with self.assertRaises(pychaperone.ChaperoneError):
                nest(deep)
            with self.assertRaises(pychaperone.ToolError):
                nest(1)
            self.assertEqual(odd(3), "fine")
            self.assertNotIn("hunter2", log.read_text())
            self.assertGreater(pychaperone.verify_receipts(log).count, 0)

    def test_harden_defaults_and_endings(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = pathlib.Path(folder).resolve()
            policy = folder / "chaperone.yaml"
            policy.write_text("version: 1\ntools:\n  t:\n    mode: allow-write\n")
            log = folder / "receipts.jsonl"
            hardened = pychaperone.harden("t", policy=policy, receipts=log)

            # A default is copied like any argument, and must be JSON.
            default = []

            @hardened
            def grow(n, items=default):
                items.append(n)
                return items

            self.assertEqual(grow(1), [1])
            self.assertEqual(grow(2), [2])
            self.assertEqual(default, [])

            @hardened
            def opaque(n, extra=object()):
                self.fail("ran")

            with self.assertRaises(pychaperone.ChaperoneError):
                opaque(1)

            class Unreadable(Exception):
                def __str__(self):
                    raise ValueError

            @hardened
            def unreadable():
                raise Unreadable

            @hardened
            def interrupted():
                # Ctrl-C reaches the gate as well as this process.
                for gate in pychaperone._gates.values():
                    if str(log) in gate._command:
                        gate._process.send_signal(signal.SIGINT)
                raise KeyboardInterrupt

            with self.assertRaises(pychaperone.ToolError):
                unreadable()
            with self.assertRaises(KeyboardInterrupt):
                interrupted()
            # Two receipts for each call that ran.
            self.assertEqual(pychaperone.verify_receipts(log).count, 8)
            self.assertEqual(grow(3), [3])

    def test_harden_refuses_what_it_cannot_run(self):
        async def coroutine():
            pass

        def generator():
            yield

        async def async_generator():
            yield

        for function in (coroutine, generator, async_generator):
            with self.assertRaises(TypeError):
                pychaperone.harden()(function)

    def test_missing_binary_raises(self):
        with self.assertRaises(pychaperone.ChaperoneError):
            pychaperone.scrub("password=hunter2", binary="/nonexistent")


    def test_harden_v2(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = pathlib.Path(folder).resolve()
            policy = folder / "chaperone.yaml"
            policy.write_text("version: 1\ntools:\n  t:\n    mode: allow-write\n")
            log = folder / "receipts.jsonl"
            t = pychaperone.harden("t", policy=policy, receipts=log, receipts_v2=True)(lambda: 1)
            self.assertEqual(t(), 1)
            self.assertIn("side-effect-receipt/v2", log.read_text())


if __name__ == "__main__":
    unittest.main()
