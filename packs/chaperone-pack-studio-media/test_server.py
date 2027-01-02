import contextlib
import io
import json
import os
import re
from pathlib import Path
import shlex
import signal
import subprocess
import socket
import sys
import tempfile
import threading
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
def locked(*args, **kwargs):
    raise PermissionError()
if os.environ.get("STUB") == "locked":
    os.unlink = locked
def send(method, url, headers=None, body=None):
    if os.environ.get("STUB") in ("cut", "locked"):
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
    def accepted(self, name, **args):
        """A call whose first request the provider took."""
        fake = server.send

        def send(method, url, headers=None, body=None):
            answer = fake(method, url, headers, body)
            server.ACCEPTED = server.ACCEPTED or method != "GET"
            return answer

        with mock.patch.object(server, "send", send):
            return self.tool(name, **args)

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
        with self.assertRaises(server.Uncertain):
            self.accepted("recraft_vectorize", image="a.png", out="a.svg")
        self.assertEqual(len(self.sent), 1)
        self.assertFalse((self.root / "a.svg").exists())

    def test_cost_is_what_the_provider_says_and_otherwise_absent(self):
        (self.root / "a.png").write_bytes(b"png")

        def vectorize(number, credits):
            answer = {"image": {"url": "https://img.recraft.ai/x"}}
            if credits is not None:
                answer["credits"] = credits
            self.providers(json.dumps(answer).encode(), b"<svg/>")
            return self.tool("recraft_vectorize", image="a.png", out=f"{number}.svg")[1]

        result = vectorize(0, 10)
        self.assertEqual(result["cost"],
                         {"unit": "recraft_api_unit", "amount": 10, "basis": "reported"})
        self.assertNotIn("credits", result)
        for number, said in enumerate((None, "10", True, -1, float("nan"), float("inf"), 10**400), 1):
            self.assertNotIn("cost", vectorize(number, said), said)

    def test_a_balance_must_be_a_number_that_can_be_passed_on(self):
        for index, said in enumerate(("false", "1e309", "NaN", "1" + "0" * 400, '"41"', "null")):
            self.providers(f'{{"credits": {said}}}'.encode())
            out = f"bad{index}.json"
            self.assertTrue(self.tool("recraft_balance", out=out)[0], said)
            self.assertFalse((self.root / out).exists(), said)
        self.providers(b'{"credits": 0}')
        self.assertEqual(self.tool("recraft_balance", out="none.json")[1]["balance_units"], 0)

    def test_speech_model_and_context(self):
        self.providers(b"a", b"b")
        self.tool("elevenlabs_tts", voice_id="v", text="hi", out="1.mp3")
        self.tool("elevenlabs_tts", voice_id="v", text="hi", model_id="eleven_turbo_v2_5",
                  previous_text="before", next_text="after", out="2.mp3")
        first, second = (json.loads(sent[3]) for sent in self.sent)
        self.assertEqual(first["model_id"], "eleven_v3")
        self.assertNotIn("previous_text", first)
        self.assertEqual((second["previous_text"], second["next_text"]), ("before", "after"))

    def test_gemini_image_is_decoded(self):
        self.providers(json.dumps({
            "usage": {"total_tokens": 79, "total_input_tokens": 7, "total_output_tokens": 23},
            "steps": [
                {"type": "user_input", "content": [
                    {"type": "image", "mime_type": "image/png", "data": "ZWNobw=="}]},
                {"type": "model_output", "content": [
                    {"type": "image", "mime_type": "image/jpeg", "data": "anBn"}]}]}).encode())
        failed, result = self.tool("nanobanana_image", prompt="a duck", aspect_ratio="1:1",
                                   image_size="1K", out="d.jpeg")
        self.assertFalse(failed)
        self.assertEqual((self.root / "d.jpeg").read_bytes(), b"jpg")
        self.assertEqual(result["mime_type"], "image/jpeg")
        self.assertEqual(result["cost"], {"unit": "gemini_token", "amount": 79,
                                          "basis": "reported", "input": 7, "output": 23})
        method, url, headers, body = self.sent[0]
        self.assertEqual(url, server.GEMINI)
        self.assertIs(json.loads(body)["store"], False)
        self.assertEqual(json.loads(body)["response_format"], {
            "type": "image", "mime_type": "image/jpeg", "aspect_ratio": "1:1",
            "image_size": "1K"})

    def test_sound_settings_and_balance(self):
        self.providers(b"audio", b'{"credits": 41, "email": "someone@example.com"}')
        self.tool("elevenlabs_sound", text="rain", prompt_influence=0.4,
                  model_id="eleven_text_to_sound_v2", output_format="wav_44100", out="r.mp3")
        self.assertEqual(self.sent[0][1],
                         f"{server.ELEVENLABS}/sound-generation?output_format=wav_44100")
        self.assertNotIn("output_format", json.loads(self.sent[0][3]))
        self.assertEqual(json.loads(self.sent[0][3])["prompt_influence"], 0.4)
        failed, result = self.tool("recraft_balance", out="credits.json")
        self.assertEqual((failed, result["balance_units"]), (False, 41))
        self.assertNotIn("credits", result)
        self.assertNotIn("cost", result)
        self.assertEqual((self.root / "credits.json").read_bytes(), b'{"credits": 41}')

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

    def test_an_argument_the_schema_does_not_name_is_refused(self):
        self.providers()
        for schema in server.schemas():
            self.assertIs(schema["inputSchema"]["additionalProperties"], False)
            args = dict.fromkeys(schema["inputSchema"]["required"], "x")
            failed, text = self.tool(schema["name"], **args, api_key=KEY)
            self.assertEqual((failed, text), (True, "missing or unknown argument"))
        self.assertEqual(self.sent, [])
        self.assertEqual(list(self.root.iterdir()), [])

    def test_no_tool_takes_a_missing_or_mistyped_argument(self):
        self.providers()
        dummy = {"string": "x", "number": 1}
        for name, (_, _, required, optional) in server.TOOLS.items():
            kinds = {**required, **optional, "out": server.TEXT}
            whole = {arg: dummy[kinds[arg]["type"]] for arg in [*required, "out"]}
            bad = [{k: v for k, v in whole.items() if k != missing} for missing in whole]
            bad += [dict(whole, **{arg: True}) for arg in kinds]
            for args in bad:
                failed, reason = self.tool(name, **args)
                self.assertTrue(failed, (name, args))
                self.assertRegex(reason, "missing or unknown argument|has the wrong type", name)
        self.assertEqual(self.sent, [])
        self.assertEqual(list(self.root.iterdir()), [])

    def test_a_hard_linked_input_is_refused(self):
        outside = self.root.parent / "secret.png"
        outside.write_bytes(b"secret")
        os.link(outside, self.root / "hard.png")
        self.providers()
        failed, text = self.tool("recraft_vectorize", image="hard.png", out="o.svg")
        self.assertTrue(failed)
        self.assertIn("hard links", text)
        self.assertEqual(self.sent, [])

    def test_a_failed_call_leaves_no_file(self):
        self.providers(server.Refused("HTTP 401"), ValueError(KEY))
        for _ in range(2):
            failed, text = self.tool("elevenlabs_sound", text="pop", out="a.mp3")
            self.assertTrue(failed)
            self.assertNotIn(KEY, text)
            self.assertFalse((self.root / "a.mp3").exists())

    def test_a_failure_after_acceptance_is_uncertain(self):
        (self.root / "a.png").write_bytes(b"png")
        link = b'{"image":{"url":"https://img.recraft.ai/x"}}'
        for tool, args, answers in (
            ("nanobanana_image", {"prompt": "x"}, [b"not json"]),
            ("elevenlabs_sound", {"text": "x"}, [b""]),
            ("recraft_vectorize", {"image": "a.png"}, [link, server.Refused("HTTP 404")]),
        ):
            self.providers(*answers)
            with self.assertRaises(server.Uncertain, msg=tool):
                self.accepted(tool, out="o.bin", **args)
            self.assertFalse((self.root / "o.bin").exists())
        self.providers(b"audio")
        full = mock.MagicMock(**{"write.side_effect": OSError()})
        with mock.patch.object(server.os, "fdopen", return_value=full):
            with self.assertRaises(server.Uncertain):
                self.accepted("elevenlabs_sound", text="x", out="w.mp3")

    def test_an_oversized_answer_is_uncertain_and_output_is_private(self):
        ok = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\naudio"
        with mock.patch.object(server, "MAX_RESPONSE", 4):
            server.ACCEPTED = False
            with self.assertRaises(server.Refused):
                self.answered("POST", ok)
            self.assertTrue(server.ACCEPTED)
        self.providers(b"audio")
        self.tool("elevenlabs_sound", text="x", out="ep/a.mp3")
        self.assertEqual((self.root / "ep/a.mp3").stat().st_mode & 0o077, 0)

    def test_transport_errors_say_whether_the_request_may_have_left(self):
        refused = urllib.error.URLError(ConnectionRefusedError())
        for raised, method, expected in (
            (refused, "POST", server.Refused),
            (urllib.error.URLError(TimeoutError()), "POST", server.Uncertain),
            (TimeoutError(), "POST", server.Uncertain),
            (TimeoutError(), "GET", server.Refused),
            (urllib.error.HTTPError("u", 302, KEY, {}, io.BytesIO()), "POST", server.Refused),
            (urllib.error.HTTPError("u", 504, KEY, {}, io.BytesIO()), "POST", server.Uncertain),
        ):
            with mock.patch.object(server.OPENER, "open", side_effect=raised):
                with self.assertRaises(expected):
                    server.send(method, "https://api.example.com/x")

    def answered(self, method, response):
        listener = socket.create_server(("127.0.0.1", 0))
        self.addCleanup(listener.close)

        def serve():
            connection = listener.accept()[0]
            with connection:
                connection.recv(65536)
                connection.sendall(response)

        thread = threading.Thread(target=serve)
        thread.start()
        try:
            url = f"http://127.0.0.1:{listener.getsockname()[1]}/x"
            return server.send(method, url, body=b"x" if method == "POST" else None)
        finally:
            thread.join()

    def test_only_a_whole_body_is_accepted(self):
        ok = b"HTTP/1.1 200 OK\r\nConnection: close\r\n"
        chunked = ok + b"Transfer-Encoding: chunked\r\n\r\n5\r\naudio\r\n"
        for whole in (ok + b"Content-Length: 5\r\n\r\naudio", chunked + b"0\r\n\r\n"):
            self.assertEqual(self.answered("POST", whole), b"audio")
        for cut in (ok + b"Content-Length: 20\r\n\r\naudio", chunked, ok + b"\r\naudio"):
            with self.assertRaises(server.Uncertain):
                self.answered("POST", cut)
            with self.assertRaises(server.Refused):
                self.answered("GET", cut)

    def test_the_character_cost_header_becomes_the_cost(self):
        answer = (b"HTTP/1.1 200 OK\r\nConnection: close\r\ncharacter-cost: 42\r\n"
                  b"Content-Length: 5\r\n\r\naudio")
        self.answered("POST", answer)
        self.assertEqual(server.characters()["cost"], {
            "unit": "elevenlabs_character_cost", "amount": 42, "basis": "reported"})
        for said in (None, "", "4.5", "-1", "many"):
            with mock.patch.object(server, "CHARACTERS", said):
                self.assertEqual(server.characters(), {}, said)

    def test_a_folder_swapped_for_a_link_is_not_followed(self):
        outside = self.root.parent / "outside"
        outside.mkdir()
        (self.root / "ep").mkdir()
        real_open = os.open

        def swap(path, flags, *args, **kwargs):
            # The folder turns into a link after the name was checked.
            if path == "ep" and not (self.root / "ep").is_symlink():
                (self.root / "ep").rmdir()
                (self.root / "ep").symlink_to(outside)
            return real_open(path, flags, *args, **kwargs)

        self.providers()
        with mock.patch.object(server.os, "open", swap):
            self.assertTrue(self.tool("elevenlabs_sound", text="pop", out="ep/a.mp3")[0])
        self.assertEqual(list(outside.iterdir()), [])
        self.assertEqual(self.sent, [])

    def test_bad_arguments_are_refused_before_anything_is_sent(self):
        (self.root / "a.png").write_bytes(b"png")
        self.providers()
        speech = {"speaker": "x", "model_id": "mist", "text": "hi"}
        for name, args, why in (
            ("elevenlabs_tts", {"voice_id": "../v", "text": "hi"}, "voice_id"),
            ("rime_tts", dict(speech, speed_alpha=0), "speed_alpha"),
            ("recraft_image_to_image",
             {"image": "a.png", "prompt": "p", "strength": 1.5}, "strength"),
            ("nanobanana_image", {"prompt": "p", "model": "gemini-3.1-pro"}, "model"),
        ):
            failed, text = self.tool(name, out="o.bin", **args)
            self.assertTrue(failed, name)
            self.assertIn(why, text, name)
            self.assertFalse((self.root / "o.bin").exists(), name)
        self.assertEqual(self.sent, [])

    def test_an_input_that_is_not_a_file_or_is_too_large_is_refused(self):
        os.mkfifo(self.root / "pipe.png")
        (self.root / "big.png").write_bytes(b"12345")
        self.providers()

        # Opening a pipe that nothing writes to would otherwise never return.
        def hung(*_):
            raise TimeoutError("the input open blocked")

        self.addCleanup(signal.signal, signal.SIGALRM, signal.signal(signal.SIGALRM, hung))
        self.addCleanup(signal.alarm, 0)
        signal.alarm(10)
        with mock.patch.object(server, "MAX_INPUT", 4):
            for image, why in (("pipe.png", "not a file"), ("big.png", "too large")):
                failed, text = self.tool("recraft_vectorize", image=image, out="o.svg")
                self.assertTrue(failed, image)
                self.assertIn(why, text, image)
        self.assertEqual(self.sent, [])

    def test_speed_goes_to_other_rime_models_as_given(self):
        self.providers(b"audio")
        self.tool("rime_tts", speaker="x", model_id="mist", text="hi", speed_alpha=2, out="a.mp3")
        body = json.loads(self.sent[0][3])
        self.assertEqual(body["speedAlpha"], 2)
        self.assertNotIn("timeScaleFactor", body)

    def test_image_to_image_and_background_removal_upload_the_input(self):
        (self.root / "a.png").write_bytes(b"png")
        link = b'{"data":[{"url":"https://img.recraft.ai/x"}]}'
        for name, endpoint, args in (
            ("recraft_image_to_image", "imageToImage",
             {"prompt": "a duck", "strength": 0.5, "style": "any", "random_seed": 7}),
            ("recraft_remove_background", "removeBackground", {}),
        ):
            self.sent = []
            self.providers(link, b"image")
            failed, result = self.tool(name, image="a.png", out=f"{endpoint}.png", **args)
            self.assertFalse(failed, result)
            self.assertEqual(self.sent[0][1], f"{server.RECRAFT}/{endpoint}")
            body = self.sent[0][3]
            self.assertIn(b"\r\n\r\npng\r\n", body)
            for field, value in args.items():
                self.assertIn(f'name="{field}"\r\n\r\n{value}\r\n'.encode(), body)
            self.assertEqual(result["input_sha256"], server.digest(b"png"))

    def test_an_input_image_goes_to_gemini_with_its_type(self):
        answer = (b'{"steps":[{"type":"model_output","content":'
                  b'[{"type":"image","mime_type":"image/jpeg","data":"anBlZw=="}]}]}')
        for number, (name, kind) in enumerate((("a.JPG", "image/jpeg"), ("b.webp", "image/webp"))):
            (self.root / name).write_bytes(b"pixels")
            self.sent = []
            self.providers(answer)
            failed, result = self.tool("nanobanana_image", prompt="p", image=name,
                                       out=f"{number}.jpg")
            self.assertFalse(failed, result)
            part = json.loads(self.sent[0][3])["input"][1]
            self.assertEqual(part, {"type": "image", "mime_type": kind, "data": "cGl4ZWxz"})
            self.assertEqual(result["input_sha256"], server.digest(b"pixels"))

    def test_an_alignment_that_does_not_finish_names_its_job(self):
        (self.root / "a.mp3").write_bytes(b"audio")
        running = b'{"job":{"status":"running"}}'
        for answers, why in (
            ([b'{"job":{"status":"rejected"}}'], "did not finish"),
            ([running] * server.POLL_LIMIT, "still running"),
        ):
            self.sent = []
            self.providers(b'{"id":"job1"}', *answers)
            with mock.patch.object(server.time, "sleep"):
                failed, text = self.tool("speechmatics_align", audio="a.mp3", out="a.json")
            self.assertTrue(failed, why)
            self.assertIn(why, text)
            self.assertIn("job job1 was created", text)
            self.assertEqual(len(self.sent), 1 + len(answers))
            self.assertFalse((self.root / "a.json").exists())

    def test_the_server_answers_the_protocol_and_skips_what_is_not_a_message(self):
        messages = [
            {"id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}},
            {"method": "notifications/initialized"},
            {"id": 2, "method": "ping"},
            {"id": 3, "method": "tools/list"},
            {"id": 4, "method": "resources/list"},
        ]
        lines = ["not json", "[1]"] + [json.dumps(message) for message in messages]
        done = subprocess.run(
            [sys.executable, "-B", str(HERE / "server.py")], input="\n".join(lines) + "\n",
            capture_output=True, text=True, check=True, timeout=30,
        )
        replies = [json.loads(line) for line in done.stdout.splitlines()]
        self.assertEqual([reply["id"] for reply in replies], [1, 2, 3, 4])
        self.assertEqual(replies[0]["result"]["protocolVersion"], "2024-11-05")
        self.assertEqual(replies[1]["result"], {})
        self.assertEqual({tool["name"] for tool in replies[2]["result"]["tools"]},
                         set(server.TOOLS))
        self.assertEqual(replies[3]["error"]["code"], -32601)

    def test_launcher_refuses_an_unknown_provider(self):
        with self.assertRaisesRegex(SystemExit, "unknown provider nobody"):
            launch.environment(["rime", "nobody"], {})

    def test_launcher_starts_the_server_with_the_chosen_keys(self):
        with mock.patch.object(launch.sys, "argv", ["launch.py", "rime"]), \
                mock.patch.object(launch.os, "execve") as execve:
            launch.main()
        path, argv, env = execve.call_args.args
        self.assertEqual((path, argv), (sys.executable,
                                        [sys.executable, "-B", str(HERE / "server.py")]))
        self.assertEqual([name for name in server.KEYS.values() if name in env], ["RIME_API_KEY"])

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
             "--share-caps", "--policy", str(HERE / "chaperone.yaml"), "--",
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

    def test_chaperone_call_runs_one_tool_with_receipts(self):
        binary = os.environ["CHAPERONE_BIN"]
        receipts = self.root.parent / "call.jsonl"
        ran = subprocess.run(
            [binary, "call", "elevenlabs_sound", "--args", '{"text":"pop","out":"c.mp3"}',
             "--receipts-v2", "--receipts", str(receipts),
             "--policy", str(HERE / "chaperone.yaml"), "--",
             sys.executable, "-B", "-c", STUB, str(HERE)],
            capture_output=True, text=True, timeout=30,
            env=dict(os.environ, HOME=str(self.root.parent)))
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertEqual(json.loads(ran.stdout)["bytes"], 5)
        outcomes = [json.loads(line)["outcome"] for line in receipts.read_text().splitlines()]
        self.assertEqual(outcomes, ["authorized", "completed"])

    def test_chaperone_redacts_no_part_of_a_cost(self):
        result = json.dumps(dict(
            server.cost("gemini_token", 79, input=7, output=23, thought=49),
            balance_units=1000))
        ran = subprocess.run([os.environ["CHAPERONE_BIN"], "scrub"], input=result,
                             capture_output=True, text=True, timeout=30)
        self.assertEqual(ran.stdout, result)

    def test_a_failed_cleanup_leaves_the_outcome_uncertain(self):
        _, log, errors = self.gated("locked")
        self.assertEqual([r["outcome"] for r in log], ["authorized", "uncertain"])
        self.assertIn("could not remove", errors)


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
        tools = yaml_tools((folder / "chaperone.yaml").read_text(encoding="utf-8"))
        self.assertEqual([tool for tool in tools if tool not in text], [])


class Policy(unittest.TestCase):
    def test_the_shipped_policy_names_exactly_the_tools_served(self):
        policy = (Path(__file__).resolve().parent / "chaperone.yaml").read_text(encoding="utf-8")
        self.assertEqual(sorted(yaml_tools(policy)), sorted(server.TOOLS))


def yaml_tools(policy):
    return re.findall(r"^  ([a-z0-9_]+):$", policy.split("\ntools:\n")[1], re.M)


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
            (root / "episode").mkdir()
            # The named provider's key is set, so the Keychain is not read. The
            # call is for a provider that was not named, so none is contacted.
            env = {"PATH": os.environ["PATH"], "HOME": str(root),
                   "RECRAFT_API_KEY": "placeholder", "PYTHONDONTWRITEBYTECODE": "1"}
            requests = [
                {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "test", "version": "0"}}},
                {"jsonrpc": "2.0", "method": "notifications/initialized"},
                {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                    "name": "rime_tts", "arguments": {
                        "text": "hello", "speaker": "a", "model_id": "m",
                        "out": "hello.mp3"}}},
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
            self.assertTrue(result.get("isError"), result)
            self.assertIn("RIME_API_KEY is not set", result["content"][0]["text"])


if __name__ == "__main__":
    unittest.main()
