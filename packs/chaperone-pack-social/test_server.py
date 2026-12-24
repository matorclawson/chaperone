import email.message
import hashlib
import io
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock
import urllib.error

import ledger
import server

HERE = Path(__file__).resolve().parent
VIDEO = b"not really a video" * 10000
SESSION = "https://www.googleapis.com/upload/youtube/v3/videos?upload_id=x"


def http(code):
    return urllib.error.HTTPError("u", code, "", {}, io.BytesIO())


class Root(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        (self.root / "media").mkdir()
        (self.root / "media/a.mp4").write_bytes(VIDEO)
        env = {name: "test-not-real" for name in server.SECRETS}
        env.update(CHAPERONE_MEDIA_ROOT=str(self.root / "media"),
                   CHAPERONE_SOCIAL_LEDGER=str(self.root / "publish.db"),
                   CHAPERONE_SOCIAL_ACCOUNT="prof-rod")
        patch = mock.patch.dict(os.environ, env)
        patch.start()
        self.addCleanup(patch.stop)
        self.args = {"account": "prof-rod", "idempotency_key": "ep1:youtube:1",
                     "video": "a.mp4", "video_sha256": hashlib.sha256(VIDEO).hexdigest(),
                     "title": "Episode 1", "description": "0:00 Start",
                     "privacy": "private", "made_for_kids": False}


class Upload(Root):
    def network(self, token=None, start=None, put=None):
        """Fakes the three requests; an exception given for one is raised."""
        self.sent, self.received = [], b""

        def send(method, url, headers, body):
            self.sent.append(method if url != server.TOKEN else "TOKEN")
            if url == server.TOKEN:
                answer = token or ({}, b'{"access_token":"t"}')
            elif method == "POST":
                located = email.message.Message()
                located["Location"] = SESSION
                answer = start or (located, b"")
            else:
                while block := body.read(8192):
                    self.received += block
                answer = put or ({}, b'{"id":"dQw4w9WgXcQ"}')
            if isinstance(answer, Exception):
                raise answer
            return answer

        patch = mock.patch.object(server, "send", send)
        patch.start()
        self.addCleanup(patch.stop)

    def upload(self, **changes):
        return server.call("youtube_upload", dict(self.args, **changes))[0]

    def state(self):
        return ledger.status(os.environ["CHAPERONE_SOCIAL_LEDGER"],
                             self.args["idempotency_key"])["state"]

    def test_a_repeat_returns_the_result_without_sending(self):
        self.network()
        first = self.upload()
        self.assertEqual(first, {"state": "published", "remote_id": "dQw4w9WgXcQ",
                                 "url": "https://youtu.be/dQw4w9WgXcQ"})
        self.assertEqual(self.received, VIDEO)
        (self.root / "media/a.mp4").unlink()
        self.assertEqual(self.upload(), first)
        self.assertEqual(self.sent, ["TOKEN", "POST", "PUT"])

    def test_another_video_or_an_empty_one_sends_nothing(self):
        self.network()
        (self.root / "media/empty.mp4").write_bytes(b"")
        for changes in ({"video_sha256": "0" * 64}, {"video": "empty.mp4"},
                        {"video": "empty.mp4", "video_sha256": hashlib.sha256(b"").hexdigest()}):
            self.assertEqual(self.upload(**changes)["state"], "not_started", changes)
        self.assertEqual(self.sent, [])
        self.assertEqual(self.state(), "not_started")

    def test_a_video_changed_during_the_upload_is_unknown(self):
        self.network()
        fake = server.send

        def change(method, url, headers, body):
            if method == "PUT":
                (self.root / "media/a.mp4").write_bytes(VIDEO[::-1])
            return fake(method, url, headers, body)

        with mock.patch.object(server, "send", change):
            with self.assertRaises(server.Uncertain):
                self.upload()
        self.assertLess(len(self.received), len(VIDEO))
        self.assertEqual(self.state(), "unknown")

    def close(self):
        return server.call("publish_close", {"idempotency_key": self.args["idempotency_key"]})

    def test_a_closed_key_never_publishes(self):
        self.network()
        closed = {"state": "failed", "reason": "closed"}
        self.assertEqual(self.close(), (closed, False))
        self.assertEqual(self.upload(), closed)
        self.assertEqual(self.upload(title="Other"), closed)
        self.assertEqual(self.sent, [])

    def test_closing_a_used_or_busy_key_changes_nothing(self):
        self.network()
        with ledger.own(os.environ["CHAPERONE_SOCIAL_LEDGER"], self.args["idempotency_key"]):
            self.assertEqual(self.close()[0], {"state": "unknown", "reason": "key_in_use"})
        self.assertEqual(self.state(), "not_started")
        published = self.upload()
        self.assertEqual(self.close()[0], published)
        self.args["idempotency_key"] = "lost"
        self.network(put=TimeoutError())
        with self.assertRaises(server.Uncertain):
            self.upload()
        self.assertEqual(self.close()[0]["state"], "unknown")

    def test_a_refusal_is_final(self):
        self.network(put=http(403))
        self.assertEqual(self.upload(), {"state": "failed", "reason": "http_403"})
        self.assertEqual(self.upload()["state"], "failed")

    def test_what_fails_before_the_bytes_leaves_the_key_free(self):
        for case in ({"token": http(400)}, {"start": http(503)}, {"start": TimeoutError()}):
            self.network(**case)
            self.assertEqual(self.upload()["state"], "not_started", case)
            self.assertEqual(self.state(), "not_started")

    def test_a_lost_or_unreadable_answer_stays_unknown_and_is_not_resent(self):
        for number, put in enumerate((TimeoutError(), http(500), http(429), ({}, b"{}"))):
            self.args["idempotency_key"] = f"k{number}"
            self.network(put=put)
            with self.assertRaises(server.Uncertain):
                self.upload()
            self.assertEqual(self.upload()["state"], "unknown")
            self.assertEqual(self.sent, ["TOKEN", "POST", "PUT"])

    def test_bad_calls_send_nothing(self):
        outside = self.root / "outside.mp4"
        outside.write_bytes(VIDEO)
        os.link(outside, self.root / "media/hard.mp4")
        (self.root / "media/link.mp4").symlink_to(outside)
        self.network()
        for changes in ({"account": "other"}, {"video": "../outside.mp4"},
                        {"video": "hard.mp4"}, {"video": "link.mp4"}, {"privacy": "friends"},
                        {"title": ""}, {"video_sha256": "abc"}, {"extra": "1"}):
            self.assertEqual(self.upload(**changes)["state"], "not_started", changes)
        self.assertEqual(self.sent, [])


class Wire(Root):
    """The hold-back against the real HTTP client, over loopback."""

    def put(self, sha256):
        listener = socket.create_server(("127.0.0.1", 0))
        self.addCleanup(listener.close)
        got = bytearray()

        def serve():
            connection = listener.accept()[0]
            with connection:
                while b"\r\n\r\n" not in got or len(got.split(b"\r\n\r\n", 1)[1]) < len(VIDEO):
                    block = connection.recv(65536)
                    if not block:
                        return
                    got.extend(block)
                connection.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")

        thread = threading.Thread(target=serve)
        thread.start()
        try:
            with open(self.root / "media/a.mp4", "rb") as file:
                server.send("PUT", f"http://127.0.0.1:{listener.getsockname()[1]}/x",
                            {"Content-Length": str(len(VIDEO))},
                            server.Checked(file, len(VIDEO), sha256))
        finally:
            thread.join()
            self.body = bytes(got).split(b"\r\n\r\n", 1)[-1]

    def test_a_changed_file_never_arrives_whole(self):
        self.put(hashlib.sha256(VIDEO).hexdigest())
        self.assertEqual(self.body, VIDEO)
        with self.assertRaises(server.Uncertain):
            self.put("0" * 64)
        self.assertLess(len(self.body), len(VIDEO))


@unittest.skipUnless(os.environ.get("CHAPERONE_BIN"), "CHAPERONE_BIN is not set")
class Gated(Root):
    def test_without_a_terminal_nothing_is_published_and_status_says_so(self):
        requests = [
            {"jsonrpc": "2.0", "id": number, "method": "tools/call",
             "params": {"name": name, "arguments": arguments}}
            for number, name, arguments in (
                (1, "youtube_upload", self.args),
                (2, "publish_status", {"idempotency_key": self.args["idempotency_key"]}),
                (3, "publish_close", {"idempotency_key": self.args["idempotency_key"]}),
            )
        ]
        proxy = subprocess.Popen(
            [os.environ["CHAPERONE_BIN"], "wrap-mcp", "--receipts-v2",
             "--receipts", str(self.root / "receipts.jsonl"),
             "--policy", str(HERE / "chaperone.yaml"), "--",
             sys.executable, "-B", str(HERE / "server.py")],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            env=dict(os.environ, HOME=str(self.root)),
            # No controlling terminal, so there is nobody to ask.
            start_new_session=True,
        )
        answers = []
        for request in requests:
            proxy.stdin.write(json.dumps(request) + "\n")
            proxy.stdin.flush()
            answers.append(json.loads(proxy.stdout.readline()))
        proxy.communicate(timeout=30)
        self.assertTrue("error" in answers[0] or answers[0]["result"]["isError"])
        status = json.loads(answers[1]["result"]["content"][0]["text"])
        self.assertEqual(status, {"state": "not_started"})
        # Closing needs no approval, so it works where publishing is denied.
        closed = json.loads(answers[2]["result"]["content"][0]["text"])
        self.assertEqual(closed, {"state": "failed", "reason": "closed"})


if __name__ == "__main__":
    unittest.main()
