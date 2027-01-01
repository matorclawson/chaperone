import contextlib
import email.message
import hashlib
import io
import json
import os
import re
from pathlib import Path
import shlex
import signal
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
CHANNEL = "UC" + "a" * 22


def channels(*ids, **more):
    return {}, json.dumps({"pageInfo": {"totalResults": len(ids)},
                           "items": [{"id": i} for i in ids], **more}).encode()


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
                     "channel_id": CHANNEL,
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
            elif url.startswith(server.CHANNELS):
                answer = channels(CHANNEL)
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

    def test_no_failure_repeats_a_credential(self):
        secret = "made-up-credential-7Qx"
        for stage in ("token", "start", "put"):
            for error in (OSError(secret), ValueError(secret), RuntimeError(secret)):
                with self.subTest(stage=stage, error=type(error).__name__):
                    self.network(**{stage: error})
                    call = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
                        "name": "youtube_upload", "arguments": dict(
                            self.args, idempotency_key=f"{stage}-{type(error).__name__}")}}
                    out, err, code = io.StringIO(), io.StringIO(), None
                    with mock.patch.dict(os.environ, dict.fromkeys(server.SECRETS, secret)), \
                            mock.patch.object(sys, "stdin", io.StringIO(json.dumps(call) + "\n")), \
                            mock.patch.object(sys, "stdout", out), \
                            mock.patch.object(sys, "stderr", err):
                        try:
                            server.main()
                        except SystemExit as exit_:
                            code = exit_.code
                    # Each stage was reached and failed as it should.
                    self.assertEqual(self.sent, ["TOKEN", "GET", "POST", "PUT"][
                        :{"token": 1, "start": 3, "put": 4}[stage]])
                    # An unforeseen error ends the server: during the upload, or
                    # before the publish handler is in place.
                    if stage == "put" or (stage == "token" and type(error) is RuntimeError):
                        self.assertEqual((code, out.getvalue()), (1, ""))
                        self.assertIn("social: ", err.getvalue())
                    else:
                        reply = json.loads(out.getvalue())["result"]
                        self.assertTrue(reply["isError"])
                        self.assertIn("not_started", reply["content"][0]["text"])
                    self.assertNotIn(secret, out.getvalue() + err.getvalue())

    def test_a_repeat_returns_the_result_without_sending(self):
        self.network()
        first = self.upload()
        self.assertEqual(first, {"state": "published", "remote_id": "dQw4w9WgXcQ",
                                 "url": "https://youtu.be/dQw4w9WgXcQ"})
        self.assertEqual(self.received, VIDEO)
        (self.root / "media/a.mp4").unlink()
        self.assertEqual(self.upload(), first)
        self.assertEqual(self.sent, ["TOKEN", "GET", "POST", "PUT"])

    def test_another_video_or_an_empty_one_sends_nothing(self):
        self.network()
        (self.root / "media/empty.mp4").write_bytes(b"")
        for changes in ({"video_sha256": "0" * 64}, {"video": "empty.mp4"},
                        {"video": "empty.mp4", "video_sha256": hashlib.sha256(b"").hexdigest()}):
            self.assertEqual(self.upload(**changes)["state"], "not_started", changes)
        self.assertEqual(self.sent, [])
        self.assertEqual(self.state(), "not_started")

    def test_a_video_changed_during_the_upload_does_not_reach_the_network(self):
        self.network()
        fake = server.send

        def change(method, url, headers, body):
            if method == "PUT":
                (self.root / "media/a.mp4").write_bytes(VIDEO[::-1])
            return fake(method, url, headers, body)

        with mock.patch.object(server, "send", change):
            self.assertEqual(self.upload()["state"], "published")
        self.assertEqual(self.received, VIDEO)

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

    def test_the_two_languages_are_set_only_as_given(self):
        for number, (given, sent) in enumerate((
            ({"language": "en"}, {"defaultLanguage": "en"}),
            ({"audio_language": "fr"}, {"defaultAudioLanguage": "fr"}),
        )):
            self.network()
            fake, bodies = server.send, []

            def keep(method, url, headers, body):
                if method == "POST" and url != server.TOKEN:
                    bodies.append(json.loads(body)["snippet"])
                return fake(method, url, headers, body)

            with mock.patch.object(server, "send", keep):
                self.upload(idempotency_key=f"lang{number}", **given)
            languages = {k: v for k, v in bodies[0].items() if k.endswith("Language")}
            self.assertEqual(languages, sent)

    def test_a_token_for_another_channel_sends_nothing(self):
        other = "UC" + "b" * 22
        for answer in (channels(other), channels(), channels(CHANNEL, other), ({}, b"{}"),
                       ({}, b'{"items":[{}]}'), http(403),
                       channels(CHANNEL, nextPageToken="more"),
                       channels(CHANNEL, prevPageToken="before"),
                       channels(CHANNEL, pageInfo={"totalResults": 2}),
                       channels(CHANNEL, pageInfo=None)):
            self.network()
            fake = server.send

            def elsewhere(method, url, headers, body):
                if url.startswith(server.CHANNELS):
                    if isinstance(answer, Exception):
                        raise answer
                    return answer
                return fake(method, url, headers, body)

            with mock.patch.object(server, "send", elsewhere):
                self.assertEqual(self.upload()["state"], "not_started", answer)
            self.assertEqual(self.sent, ["TOKEN"])
        self.network()
        for channel in ("", "UCshort"):
            self.assertEqual(self.upload(channel_id=channel)["state"], "not_started")
        self.assertEqual(self.sent, [])

    def test_keys_from_before_the_channel_was_named_keep_their_outcome(self):
        db = os.environ["CHAPERONE_SOCIAL_LEDGER"]
        published = {"state": "published", "remote_id": "old-video-id"}
        old = {k: v for k, v in self.args.items() if k != "channel_id"}
        content = ledger.digest("youtube_upload", {
            k: v for k, v in old.items() if k not in ("idempotency_key", "video")}, [])
        for key, result in (("done", published), ("open", None)):
            with ledger.own(db, key) as post:
                post.claim(content)
                if result:
                    post.record(result)
        self.network()
        unknown = {"state": "unknown", "reason": "no_result_recorded"}
        for key, held in (("done", published), ("open", unknown)):
            for args in (dict(old, idempotency_key=key), dict(self.args, idempotency_key=key)):
                self.assertEqual(server.call("youtube_upload", args)[0], held, key)
            changed = dict(old, idempotency_key=key, title="Other")
            self.assertEqual(server.call("youtube_upload", changed)[0]["state"], "unknown")
        # A key holding nothing still needs the channel.
        self.assertEqual(server.call("youtube_upload", old)[0]["state"], "not_started")
        self.assertEqual(self.sent, [])

    def test_a_key_that_names_its_channel_is_not_answered_without_one(self):
        self.network()
        self.upload()
        old = {k: v for k, v in self.args.items() if k != "channel_id"}
        self.assertEqual(server.call("youtube_upload", old)[0]["state"], "unknown")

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
            self.assertEqual(self.sent, ["TOKEN", "GET", "POST", "PUT"])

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

    def test_no_tool_takes_a_missing_or_unknown_field(self):
        self.network()
        dummy = {"string": "x", "boolean": True, "array": []}
        for name, (_, _, fields, required) in server.TOOLS.items():
            whole = {field: dummy[fields[field]["type"]] for field in required}
            short = dict(list(whole.items())[1:])
            for args in (None, short, dict(whole, extra="1")):
                outcome, failed = server.call(name, args)
                self.assertTrue(failed, (name, args))
                self.assertRegex(outcome["reason"],
                                 "missing or unknown field|takes idempotency_key", name)
        self.assertEqual(self.sent, [])


THUMBNAIL_SET = b'{"kind":"youtube#thumbnailSetResponse","items":[{}]}'


class Assets(Root):
    def network(self, answer=None):
        self.sent = []

        def send(method, url, headers, body):
            if url == server.TOKEN:
                return {}, b'{"access_token":"t"}'
            if url.startswith(server.CHANNELS):
                return channels(CHANNEL)
            self.sent.append((url, headers, body))
            if isinstance(answer, Exception):
                raise answer
            thumbnail = url.startswith(server.THUMBNAILS)
            return answer or ({}, THUMBNAIL_SET if thumbnail else b'{"id":"caption-id-1"}')

        patch = mock.patch.object(server, "send", send)
        patch.start()
        self.addCleanup(patch.stop)

    def setUp(self):
        super().setUp()
        (self.root / "media/t.png").write_bytes(b"png bytes")
        (self.root / "media/c.srt").write_bytes(b"1\ncaption")
        common = {"account": "prof-rod", "channel_id": CHANNEL, "video_id": "dQw4w9WgXcQ"}
        self.thumbnail = dict(common, idempotency_key="t1", image="t.png",
                              image_sha256=hashlib.sha256(b"png bytes").hexdigest())
        self.caption = dict(common, idempotency_key="c1", captions_file="c.srt",
                            captions_sha256=hashlib.sha256(b"1\ncaption").hexdigest(),
                            language="en-US", name="English")

    def test_the_approved_bytes_are_sent_once(self):
        self.network()
        for tool, args, remote, data in (
            ("youtube_thumbnail", self.thumbnail, "dQw4w9WgXcQ", b"png bytes"),
            ("youtube_caption", self.caption, "caption-id-1", b"1\ncaption"),
        ):
            first = server.call(tool, args)
            self.assertEqual(first, ({"state": "published", "remote_id": remote,
                                      "url": "https://youtu.be/dQw4w9WgXcQ"}, False))
            self.assertEqual(server.call(tool, args), first)
            self.assertIn(data, self.sent[-1][2])
        self.assertEqual(len(self.sent), 2)

    def test_a_refusal_is_final_and_a_lost_answer_is_unknown(self):
        self.network(http(403))
        self.assertEqual(server.call("youtube_thumbnail", self.thumbnail)[0]["state"], "failed")
        for answer in (TimeoutError(), http(500), ({}, b"{}")):
            key = f"c-{len(self.id())}-{type(answer).__name__}"
            args = dict(self.caption, idempotency_key=key)
            self.network(answer)
            with self.assertRaises(server.Uncertain):
                server.call("youtube_caption", args)
            self.assertEqual(server.call("youtube_caption", args)[0]["state"], "unknown")
            self.assertEqual(len(self.sent), 1)

    def test_a_reply_that_does_not_confirm_is_unknown(self):
        for number, body in enumerate((b"null", b"{}", b'{"items":[{}]}',
                                       b'{"kind":"youtube#thumbnailSetResponse","items":[]}')):
            args = dict(self.thumbnail, idempotency_key=f"bad{number}")
            self.network(({}, body))
            with self.assertRaises(server.Uncertain):
                server.call("youtube_thumbnail", args)
            self.assertEqual(server.call("youtube_thumbnail", args)[0]["state"], "unknown")

    def test_other_files_and_ids_send_nothing(self):
        self.network()
        (self.root / "media/big.png").write_bytes(b"x" * (server.MAX_THUMBNAIL + 1))
        for tool, args in (
            ("youtube_thumbnail", dict(self.thumbnail, image_sha256="0" * 64)),
            ("youtube_thumbnail", dict(self.thumbnail, image="big.png")),
            ("youtube_thumbnail", dict(self.thumbnail, image="c.srt")),
            ("youtube_thumbnail", dict(self.thumbnail, video_id="a&b=cdefgh")),
            ("youtube_caption", dict(self.caption, captions_sha256="0" * 64)),
            ("youtube_caption", dict(self.caption, language="en\r\nX")),
        ):
            self.assertEqual(server.call(tool, args)[0]["state"], "not_started", args)
        self.assertEqual(self.sent, [])


class Changes(Root):
    VIDEO_ID = "dQw4w9WgXcQ"
    NOW = {
        "snippet": {"title": "Old", "categoryId": "27", "description": "Keep",
                    "tags": ["a"], "defaultAudioLanguage": "en-GB", "channelId": "c"},
        "status": {"privacyStatus": "private", "embeddable": True, "license": "youtube",
                   "publicStatsViewable": True, "publishAt": "2027-01-01T00:00:00Z",
                   "uploadStatus": "processed"},
    }

    def network(self, now=None, answer=None):
        self.sent = []
        found = json.dumps({"items": [now or self.NOW]}).encode()

        def send(method, url, headers, body):
            if url == server.TOKEN:
                return {}, b'{"access_token":"t"}'
            if url.startswith(server.CHANNELS):
                return channels(CHANNEL)
            self.sent.append((method, url, body))
            if method == "GET":
                return {}, found
            if isinstance(answer, Exception):
                raise answer
            made = self.VIDEO_ID if method == "PUT" else "item-id-0001"
            return answer or ({}, json.dumps({"id": made}).encode())

        patch = mock.patch.object(server, "send", send)
        patch.start()
        self.addCleanup(patch.stop)

    def change(self, key, **changes):
        return server.call("youtube_update", {"account": "prof-rod", "idempotency_key": key,
                                              "channel_id": CHANNEL,
                                              "video_id": self.VIDEO_ID, **changes})[0]

    def test_making_public_keeps_the_settings_and_leaves_the_text(self):
        self.network()
        self.assertEqual(self.change("u1", privacy="public")["state"], "published")
        method, url, body = self.sent[-1]
        self.assertEqual((method, url), ("PUT", f"{server.VIDEOS}?part=status"))
        self.assertEqual(json.loads(body), {"id": self.VIDEO_ID, "status": {
            "privacyStatus": "public", "embeddable": True, "license": "youtube",
            "publicStatsViewable": True}})

    def test_new_text_keeps_the_rest_of_the_snippet(self):
        self.network()
        self.change("u2", title="New")
        _, url, body = self.sent[-1]
        self.assertTrue(url.endswith("?part=snippet"))
        self.assertEqual(json.loads(body)["snippet"], {
            "title": "New", "categoryId": "27", "description": "Keep", "tags": ["a"],
            "defaultAudioLanguage": "en-GB"})

    def test_an_update_naming_another_video_is_unknown(self):
        for number, body in enumerate((b"null", b"{}", b'{"id":"another-video"}')):
            self.network(answer=({}, body))
            with self.assertRaises(server.Uncertain):
                self.change(f"bad{number}", privacy="public")
            self.assertEqual(self.change(f"bad{number}", privacy="public")["state"], "unknown")

    def test_an_audio_language_is_never_left_to_reset(self):
        sparse = {"snippet": {"title": "Old", "categoryId": "27"}, "status": {}}
        self.network(sparse)
        self.assertEqual(self.change("s1", title="New")["state"], "not_started")
        self.assertEqual([method for method, _, _ in self.sent], ["GET"])
        # Nothing was written, so the key is free.
        self.assertEqual(self.change("s1", title="New", audio_language="en-GB")["state"],
                         "published")
        self.assertEqual(json.loads(self.sent[-1][2])["snippet"], {
            "title": "New", "categoryId": "27", "defaultAudioLanguage": "en-GB"})

    def test_an_unreadable_video_is_not_written(self):
        for now, changes in (
            ({"snippet": {}, "status": {}}, {"title": "New"}),
            ({"snippet": {}, "status": {"privacyStatus": "private"}}, {"privacy": "public"}),
        ):
            self.network(now)
            self.assertEqual(self.change("u3", **changes)["state"], "not_started")
            self.assertEqual([method for method, _, _ in self.sent], ["GET"])
        self.assertEqual(self.change("u3")["state"], "not_started")

    def test_a_playlist_add_is_sent_once(self):
        self.network()
        args = {"account": "prof-rod", "idempotency_key": "p1", "video_id": self.VIDEO_ID,
                "channel_id": CHANNEL,
                "playlist_id": "PL0123456789"}
        first = server.call("youtube_playlist_add", args)
        self.assertEqual(first[0]["remote_id"], "item-id-0001")
        self.assertEqual(server.call("youtube_playlist_add", args), first)
        self.assertEqual(len(self.sent), 1)
        self.network(answer=TimeoutError())
        with self.assertRaises(server.Uncertain):
            server.call("youtube_playlist_add", dict(args, idempotency_key="p2"))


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
    def test_the_shipped_policy_denies_update(self):
        policy = (HERE / "chaperone.yaml").read_text()
        self.assertIn("  youtube_update:\n    mode: deny\n", policy)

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


class Policy(unittest.TestCase):
    def test_the_shipped_policy_names_exactly_the_tools_served(self):
        policy = (HERE / "chaperone.yaml").read_text(encoding="utf-8")
        named = re.findall(r"^  ([a-z0-9_]+):$", policy.split("\ntools:\n")[1], re.M)
        self.assertEqual(sorted(named), sorted(server.TOOLS))


class Skill(unittest.TestCase):
    def test_the_skill_is_one_every_agent_takes(self):
        folder = Path(__file__).resolve().parent
        text = (folder / "SKILL.md").read_text(encoding="utf-8")
        name, description = text.split("---\n")[1].splitlines()
        self.assertEqual(name, f"name: {folder.name}")
        self.assertRegex(folder.name, r"^[a-z0-9]+(-[a-z0-9]+)*$")
        key, value = description.split(": ", 1)
        self.assertEqual(key, "description")
        # Plain YAML: nothing that would start a mapping or a comment.
        self.assertTrue(value[0].isalpha() and ": " not in value and " #" not in value)
        self.assertLessEqual(len(value), 1024)


@unittest.skipUnless(os.environ.get("CHAPERONE_BIN"), "CHAPERONE_BIN is not set")
class SkillCommand(unittest.TestCase):
    """One call through the server registered as SKILL.md says to."""

    def test_the_registered_command_answers_a_call(self):
        folder = Path(__file__).resolve().parent
        text = (folder / "SKILL.md").read_text(encoding="utf-8")
        block = text.split("```sh\n")[1].split("```")[0].replace("\\\n", " ")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            words = shlex.split(block)
            command = [word.replace("PACK", str(folder)).replace("=/abs/", f"={root}/")
                       for word in words[words.index("--") + 1:]]
            command[command.index("chaperone")] = os.environ["CHAPERONE_BIN"]
            env = {"PATH": os.environ["PATH"], "HOME": str(root),
                   "PYTHONDONTWRITEBYTECODE": "1"}
            requests = [
                {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "test", "version": "0"}}},
                {"jsonrpc": "2.0", "method": "notifications/initialized"},
                {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                    "name": "publish_status", "arguments": {"idempotency_key": "never-used"}}},
            ]
            # A home of its own, for the receipts and the shared counts.
            # stdin stays open until the call is answered: once it closes, Chaperone
            # gives the server only a few seconds, and a slow machine can need more.
            ran = subprocess.Popen(command, env=env, text=True, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   start_new_session=True)

            def stop():
                # The whole group: killing Chaperone alone would leave the server running.
                with contextlib.suppress(ProcessLookupError, PermissionError):
                    os.killpg(ran.pid, signal.SIGKILL)

            limit = threading.Timer(60, stop)
            limit.start()
            answers = {}
            try:
                ran.stdin.write("".join(json.dumps(r) + "\n" for r in requests))
                ran.stdin.flush()
                for line in ran.stdout:
                    answer = json.loads(line)
                    answers[answer.get("id")] = answer
                    if 2 in answers:
                        break
                _, errors = ran.communicate()
            finally:
                limit.cancel()
                stop()
                with ran:  # closes the pipes and reaps
                    pass
            self.assertIn(2, answers, errors)
            result = answers[2]["result"]
            self.assertFalse(result.get("isError"), result)
            self.assertIn("not_started", result["content"][0]["text"])


if __name__ == "__main__":
    unittest.main()
