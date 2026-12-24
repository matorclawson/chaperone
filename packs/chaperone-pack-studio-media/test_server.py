import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import urllib.error

import launch
import server

HERE = Path(__file__).resolve().parent
KEY = "test-key-not-real"
# Runs the real server with the network replaced.
STUB = """
import os, sys
sys.path.insert(0, sys.argv[1])
import server
def send(method, url, headers=None, body=None):
    if os.environ.get("STUB") == "cut":
        raise server.Uncertain("cut off")
    return b"audio"
server.send = send
server.main()
"""


class Root(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve() / "media"
        self.root.mkdir()
        env = {name: KEY for name in server.KEYS.values()}
        env["CHAPERONE_MEDIA_ROOT"] = str(self.root)
        patch = mock.patch.dict(os.environ, env)
        patch.start()
        self.addCleanup(patch.stop)
        self.sent = []


class Media(Root):
    def providers(self, *answers):
        queue = list(answers)

        def send(method, url, headers=None, body=None):
            self.sent.append((method, url, headers or {}, body))
            answer = queue.pop(0)
            if isinstance(answer, Exception):
                raise answer
            return answer

        patch = mock.patch.object(server, "send", send)
        patch.start()
        self.addCleanup(patch.stop)

    def tool(self, name, **args):
        reply = server.respond({"id": 1, "method": "tools/call",
                                "params": {"name": name, "arguments": args}})
        result = reply["result"]
        text = result["content"][0]["text"]
        return result["isError"], text if result["isError"] else json.loads(text)

    def test_speech_is_saved_and_the_key_stays_in_the_header(self):
        self.providers(b"audio")
        failed, result = self.tool("elevenlabs_tts", voice_id="abc1", text="hi", out="ep1/a.mp3")
        self.assertFalse(failed)
        self.assertEqual((self.root / "ep1/a.mp3").read_bytes(), b"audio")
        method, url, headers, body = self.sent[0]
        self.assertEqual(url, f"{server.ELEVENLABS}/text-to-speech/abc1")
        self.assertEqual(headers["xi-api-key"], KEY)
        self.assertNotIn(KEY, json.dumps(result) + url + body.decode())

    def test_coda_speed_is_inverted(self):
        self.providers(b"audio")
        self.tool("rime_tts", speaker="x", model_id="coda", text="hi", speed_alpha=2, out="a.mp3")
        self.assertEqual(json.loads(self.sent[0][3])["timeScaleFactor"], 0.5)

    def test_align_polls_until_done(self):
        (self.root / "a.mp3").write_bytes(b"audio")
        self.providers(b'{"id":"job1"}', b'{"job":{"status":"running"}}',
                       b'{"job":{"status":"done"}}', b'{"results":[]}')
        with mock.patch.object(server.time, "sleep"):
            failed, result = self.tool("speechmatics_align", audio="a.mp3", out="a.json")
        self.assertFalse(failed)
        self.assertEqual(result["job_id"], "job1")
        self.assertEqual((self.root / "a.json").read_bytes(), b'{"results":[]}')

    def test_recraft_download_carries_no_key(self):
        (self.root / "a.png").write_bytes(b"png")
        self.providers(b'{"credits":1,"image":{"url":"https://img.recraft.ai/x"}}', b"<svg/>")
        failed, _ = self.tool("recraft_vectorize", image="a.png", out="a.svg")
        self.assertFalse(failed)
        self.assertEqual(self.sent[1][2], {})

    def test_recraft_link_elsewhere_is_not_followed(self):
        (self.root / "a.png").write_bytes(b"png")
        self.providers(b'{"image":{"url":"https://recraft.ai.example.com/x"}}')
        failed, _ = self.tool("recraft_vectorize", image="a.png", out="a.svg")
        self.assertTrue(failed)
        self.assertEqual(len(self.sent), 1)
        self.assertFalse((self.root / "a.svg").exists())

    def test_gemini_image_is_decoded(self):
        self.providers(json.dumps({"candidates": [{"content": {"parts": [
            {"inlineData": {"mimeType": "image/png", "data": "cG5n"}}]}}]}).encode())
        failed, _ = self.tool("nanobanana_image", prompt="a duck", out="d.png")
        self.assertFalse(failed)
        self.assertEqual((self.root / "d.png").read_bytes(), b"png")

    def test_paths_that_are_refused_send_nothing(self):
        outside = self.root.parent / "secret.png"
        outside.write_bytes(b"secret")
        (self.root / "link.png").symlink_to(outside)
        (self.root / ".env.png").write_bytes(b"x")
        (self.root / "keys.pem").write_bytes(b"x")
        (self.root / "ok.png").write_bytes(b"x")
        (self.root / "taken.svg").write_bytes(b"keep")
        self.providers()
        for image in ("../secret.png", str(outside), "link.png", ".env.png", "keys.pem"):
            self.assertTrue(self.tool("recraft_vectorize", image=image, out="o.svg")[0], image)
        for out in ("../o.svg", "taken.svg", ".hidden/o.svg"):
            self.assertTrue(self.tool("recraft_vectorize", image="ok.png", out=out)[0], out)
        self.assertEqual(self.sent, [])
        self.assertEqual((self.root / "taken.svg").read_bytes(), b"keep")

    def test_a_failed_call_leaves_no_file(self):
        self.providers(server.Refused("HTTP 401"), ValueError(KEY))
        for _ in range(2):
            failed, text = self.tool("elevenlabs_sound", text="pop", out="a.mp3")
            self.assertTrue(failed)
            self.assertNotIn(KEY, text)
            self.assertFalse((self.root / "a.mp3").exists())

    def test_transport_errors_say_whether_the_request_may_have_left(self):
        refused = urllib.error.URLError(ConnectionRefusedError())
        for raised, method, expected in (
            (refused, "POST", server.Refused),
            (urllib.error.URLError(TimeoutError()), "POST", server.Uncertain),
            (TimeoutError(), "POST", server.Uncertain),
            (TimeoutError(), "GET", server.Refused),
            (urllib.error.HTTPError("u", 302, KEY, {}, io.BytesIO()), "POST", server.Refused),
        ):
            with mock.patch.object(server.OPENER, "open", side_effect=raised):
                with self.assertRaises(expected):
                    server.send(method, "https://api.example.com/x")

    def test_launcher_gives_only_the_named_providers_keys(self):
        security = self.root / "security"
        security.write_text("#!/bin/sh\necho from-keychain\n")
        security.chmod(0o700)
        env = launch.environment(["rime", "recraft"], {"RIME_API_KEY": "set",
                                 "GEMINI_API_KEY": "other"}, str(security))
        self.assertEqual(env, {"RIME_API_KEY": "set", "RECRAFT_API_KEY": "from-keychain"})
        security.write_text("#!/bin/sh\nexit 44\n")
        with self.assertRaises(SystemExit):
            launch.environment(["recraft"], {}, str(security))


@unittest.skipUnless(os.environ.get("CHAPERONE_BIN"), "CHAPERONE_BIN is not set")
class Gated(Root):
    """The server behind the real wrap-mcp, with the shipped policy."""

    def gated(self, mode=""):
        receipts = self.root.parent / f"receipts{mode}.jsonl"
        request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "elevenlabs_sound", "arguments": {"text": "pop", "out": f"a{mode}.mp3"}}}
        binary = os.environ["CHAPERONE_BIN"]
        proxy = subprocess.Popen(
            [binary, "wrap-mcp", "--receipts-v2", "--receipts", str(receipts),
             "--policy", str(HERE / "chaperone.yaml"), "--",
             sys.executable, "-B", "-c", STUB, str(HERE)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, env=dict(os.environ, STUB=mode, HOME=str(self.root.parent)),
        )
        proxy.stdin.write(json.dumps(request) + "\n")
        proxy.stdin.flush()
        answer = proxy.stdout.readline()
        _, errors = proxy.communicate(timeout=30)
        verified = subprocess.run([binary, "receipts", "verify", str(receipts)],
                                  capture_output=True, text=True, check=True)
        log = [json.loads(line) for line in receipts.read_text().splitlines()]
        return answer, log, verified.stderr + errors

    def test_a_call_is_receipted_and_its_hash_survives_redaction(self):
        answer, log, _ = self.gated()
        result = json.loads(json.loads(answer)["result"]["content"][0]["text"])
        self.assertEqual(result, {"bytes": 5, "sha256": server.digest(b"audio")})
        self.assertEqual((self.root / "a.mp3").read_bytes(), b"audio")
        self.assertEqual([r["outcome"] for r in log], ["authorized", "completed"])

    def test_a_lost_answer_is_receipted_as_uncertain(self):
        _, log, errors = self.gated("cut")
        self.assertEqual([r["outcome"] for r in log], ["authorized", "uncertain"])
        self.assertIn("uncertain", errors)
        self.assertFalse((self.root / "acut.mp3").exists())


if __name__ == "__main__":
    unittest.main()
