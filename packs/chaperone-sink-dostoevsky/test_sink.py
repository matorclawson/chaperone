import os
import pathlib
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from unittest import mock
from urllib.parse import parse_qs, urlsplit

import sink

ROOT = pathlib.Path(__file__).resolve().parents[2]
LOG = ROOT / "contracts" / "chaperone-v1" / "fixtures" / "receipts.jsonl"
BINARY = os.environ.get("CHAPERONE_BIN")


class Gateway(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    seen = []
    status = 200
    offset = "1"

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        query = {k: v[0] for k, v in parse_qs(urlsplit(self.path).query).items()}
        type(self).seen.append((urlsplit(self.path).path, query, self.headers["Authorization"], body))
        self.send_response(type(self).status)
        if type(self).status == 307:
            self.send_header("Location", "http://192.0.2.1/")
        else:
            self.send_header("Dostoevsky-Partition", "0")
            if type(self).offset is not None:
                self.send_header("Dostoevsky-Offset", type(self).offset)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *args):
        pass


@unittest.skipUnless(BINARY, "CHAPERONE_BIN is not set")
class Sink(unittest.TestCase):
    def setUp(self):
        Gateway.seen, Gateway.status, Gateway.offset = [], 200, "1"
        server = HTTPServer(("127.0.0.1", 0), Gateway)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_port}"

    def test_every_line_is_sent_once_in_order(self):
        self.assertEqual(sink.ship(LOG, self.url, "t", "token", BINARY), 3)
        lines = LOG.read_bytes().split(b"\n")[:3]
        self.assertEqual([seen[3] for seen in Gateway.seen], lines)
        self.assertEqual({seen[0] for seen in Gateway.seen}, {"/dostoevsky/client/v1/publish"})
        self.assertEqual({seen[2] for seen in Gateway.seen}, {"Bearer token"})
        self.assertEqual(len({seen[1]["key"] for seen in Gateway.seen}), 1)
        ids = [seen[1]["id"] for seen in Gateway.seen]
        self.assertEqual(len(set(ids)), 3)
        self.assertTrue(all(i.encode() in line for i, line in zip(ids, lines)))

    def test_a_log_that_does_not_verify_is_not_sent(self):
        with tempfile.TemporaryDirectory() as folder:
            bad = pathlib.Path(folder) / "bad.jsonl"
            bad.write_bytes(LOG.read_bytes().replace(b'"deny"', b'"allow"'))
            with self.assertRaises(sink.SinkError):
                sink.ship(bad, self.url, "t", "token", BINARY)
        self.assertEqual(Gateway.seen, [])

    def test_a_refusal_or_redirect_stops_it(self):
        for status in (401, 307):
            Gateway.seen, Gateway.status = [], status
            with self.assertRaisesRegex(sink.SinkError, str(status)):
                sink.ship(LOG, self.url, "t", "token", BINARY)
            self.assertEqual(len(Gateway.seen), 1)

    def test_a_success_without_an_offset_is_not_an_acknowledgement(self):
        Gateway.offset = None
        with self.assertRaisesRegex(sink.SinkError, "status 200 after 0 receipts"):
            sink.ship(LOG, self.url, "t", "token", BINARY)
        self.assertEqual(len(Gateway.seen), 1)

    def test_an_unreachable_gateway_is_reported_without_the_token(self):
        refused = mock.patch.object(
            sink.http.client.HTTPConnection, "connect", side_effect=ConnectionRefusedError
        )
        with refused, self.assertRaisesRegex(sink.SinkError, "cannot publish after 0 receipts") as raised:
            sink.ship(LOG, self.url, "t", "secret", BINARY)
        self.assertNotIn("secret", str(raised.exception))
        self.assertEqual(Gateway.seen, [])

    def test_a_bad_token_or_url_is_refused_without_being_repeated(self):
        for token in ("", "secret\nvalue", "secret value", "secret\u00e9"):
            with self.assertRaises(sink.SinkError) as raised:
                sink.ship(LOG, self.url, "t", token, BINARY)
            self.assertNotIn("secret", str(raised.exception))
        for url in ("http://127.0.0.1:x", "http://u:secret@127.0.0.1", self.url + "?a=secret"):
            with self.assertRaises(sink.SinkError) as raised:
                sink.connect(url)
            self.assertNotIn("secret", str(raised.exception))
        self.assertEqual(Gateway.seen, [])

    def test_the_verifier_is_not_given_the_token(self):
        with tempfile.TemporaryDirectory() as folder:
            probe = pathlib.Path(folder) / "chaperone"
            probe.write_text('#!/bin/sh\n[ -z "${DOSTOEVSKY_TOKEN+x}" ]\n')
            probe.chmod(0o700)
            with mock.patch.dict(os.environ, {"DOSTOEVSKY_TOKEN": "secret"}):
                self.assertEqual(sink.ship(LOG, self.url, "t", "secret", str(probe)), 3)

    def test_the_token_is_not_sent_in_clear_off_this_machine(self):
        for url in ("http://example.com", "http://10.0.0.1:8787", "ftp://127.0.0.1"):
            with self.assertRaises(sink.SinkError):
                sink.connect(url)

    def command(self, log, token="secret"):
        environment = {k: v for k, v in os.environ.items() if k != "DOSTOEVSKY_TOKEN"}
        if token is not None:
            environment["DOSTOEVSKY_TOKEN"] = token
        return subprocess.run(
            [sys.executable, "-B", sink.__file__, str(log), "--url", self.url, "--chaperone", BINARY],
            capture_output=True, text=True, env=environment, timeout=60,
        )

    def test_the_command_reports_what_was_acknowledged(self):
        done = self.command(LOG)
        self.assertEqual((done.returncode, done.stdout), (0, "ok: 3 receipt(s) acknowledged\n"))
        self.assertEqual({seen[1]["topic"] for seen in Gateway.seen}, {"chaperone-receipts"})

    def test_the_command_needs_a_token_in_the_environment(self):
        for token in (None, ""):
            done = self.command(LOG, token)
            self.assertEqual((done.returncode, done.stderr), (1, "set DOSTOEVSKY_TOKEN\n"))
        self.assertEqual(Gateway.seen, [])

    def test_the_command_fails_without_printing_the_token(self):
        Gateway.status = 401
        for log, reason in ((LOG, "status 401"), (LOG.with_name("absent.jsonl"), "absent.jsonl")):
            done = self.command(log)
            self.assertEqual((done.returncode, done.stdout), (1, ""))
            self.assertTrue(done.stderr.startswith("sink failed: "), done.stderr)
            self.assertIn(reason, done.stderr)
            self.assertNotIn("secret", done.stderr)
        self.assertEqual(len(Gateway.seen), 1)

    def test_an_empty_log_sends_nothing(self):
        with tempfile.TemporaryDirectory() as folder:
            empty = pathlib.Path(folder) / "empty.jsonl"
            empty.write_bytes(b"")
            self.assertEqual(sink.ship(empty, self.url, "t", "token", BINARY), 0)
        self.assertEqual(Gateway.seen, [])


if __name__ == "__main__":
    unittest.main()
