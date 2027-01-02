import email.message
import hashlib
import json
import os
import unittest
from unittest import mock

import bluesky
import instagram
import linkedin
import server
import x
from test_server import HERE, Root, http

PNG, MP4 = b"png bytes" * 100, b"mp4 bytes" * 1000
DID = "did:plc:abc123"
URI = f"at://{DID}/app.bsky.feed.post/3kxyz"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def reply(body=None, **headers):
    message = email.message.Message()
    for name, value in headers.items():
        message[name.replace("_", "-")] = value
    return message, b"" if body is None else json.dumps(body).encode()


class Network(Root):
    """Routes each request by a piece of its URL; the last request that
    publishes is named in FINAL."""

    def setUp(self):
        super().setUp()
        (self.root / "media/a.png").write_bytes(PNG)
        (self.root / "media/v.mp4").write_bytes(MP4)
        env = {"LINKEDIN_AUTHOR": "urn:li:organization:5", "INSTAGRAM_USER_ID": "17",
               "X_ACCESS_TOKEN": "test-x", "LINKEDIN_ACCESS_TOKEN": "test-li",
               "INSTAGRAM_ACCESS_TOKEN": "test-ig",
               "BLUESKY_IDENTIFIER": "duck.example", "BLUESKY_APP_PASSWORD": "test-bsky"}
        patch = mock.patch.dict(os.environ, env)
        patch.start()
        self.addCleanup(patch.stop)
        for module in (x, linkedin, instagram):
            quiet = mock.patch.object(module.time, "sleep")
            quiet.start()
            self.addCleanup(quiet.stop)

    def network(self, routes):
        self.sent = []

        def send(method, url, headers, body):
            if hasattr(body, "read"):
                body = b"".join(iter(lambda: body.read(8192), b""))
            self.sent.append((method, url, headers, body))
            for part, answer in routes:
                if part in url:
                    if isinstance(answer, Exception):
                        raise answer
                    return answer
            raise AssertionError(f"unexpected request {url}")

        patch = mock.patch.object(server, "send", send)
        patch.start()
        self.addCleanup(patch.stop)

    def stops(self, routes, publishes, call):
        """The call is given up before the request that publishes."""
        self.network(routes)
        result = call()
        self.assertEqual(result["state"], "not_started", result)
        self.assertNotIn(publishes, [sent[1] for sent in self.sent])
        return result

    def post(self, tool, key="k1", **fields):
        target = {"x_post": {"user_id": "42"}, "instagram_publish": {"user_id": "17"},
                  "linkedin_post": {"author": "urn:li:organization:5"},
                  "bluesky_post": {"did": DID}}[tool]
        return server.call(tool, {"account": "prof-rod", "idempotency_key": key,
                                  **target, **fields})[0]


X_ROUTES = [
    ("users/me", reply({"data": {"id": "42"}})),
    ("initialize", reply({"data": {"id": "900"}})),
    ("/append", reply({})),
    ("/finalize", reply({"data": {"processing_info": {"state": "pending",
                                                     "check_after_secs": 1}}})),
    ("command=STATUS", reply({"data": {"processing_info": {"state": "succeeded"}}})),
    ("/2/tweets", reply({"data": {"id": "123"}})),
]


BSKY_ROUTES = [
    ("createSession", reply({"did": DID, "accessJwt": "jwt"})),
    ("uploadBlob", reply({"blob": {"$type": "blob", "ref": {"$link": "cid"}}})),
    ("createRecord", reply({"uri": URI, "cid": "c"})),
]


class Bluesky(Network):
    def test_an_image_goes_up_and_one_post_is_made(self):
        self.network(BSKY_ROUTES)
        args = {"text": "caf\u00e9 (see https://example.com/a).", "media": ["a.png"],
                "media_sha256": [digest(PNG)], "media_alt": ["a duck"]}
        first = self.post("bluesky_post", **args)
        self.assertEqual(first, {"state": "published", "remote_id": URI,
                                 "url": f"https://bsky.app/profile/{DID}/post/3kxyz"})
        self.assertEqual(self.post("bluesky_post", **args), first)
        self.assertEqual(len(self.sent), 3)
        self.assertEqual(self.sent[1][3], PNG)
        record = json.loads(self.sent[2][3])["record"]
        self.assertEqual(record["embed"]["images"][0]["alt"], "a duck")
        span = record["facets"][0]["index"]
        self.assertEqual(args["text"].encode()[span["byteStart"]:span["byteEnd"]],
                         b"https://example.com/a")

    def test_only_the_address_is_linked(self):
        url = "https://example.com/a_(b)?q=1"
        for before, after in (("[", "]"), ("`", "`"), ("(", ")."), ("{", "}"), ("<", ">"),
                              ('"', '",'), ("\u201c", "\u201d"), ("\u00ab", "\u00bb"),
                              ("**", "**"), ("", "\u2026"), ("\uff08", "\uff09\u3002"),
                              ("[the page](", ")")):
            text = f"caf\u00e9 {before}{url}{after}"
            (facet,) = bluesky.facets(text)
            span = facet["index"]
            self.assertEqual(facet["features"][0]["uri"], url, text)
            self.assertEqual(text.encode()[span["byteStart"]:span["byteEnd"]], url.encode(), text)
        for text in ("https://", "https://.", "see https://)", "`https://`", "https://[x]",
                     "http://localhost", "https://..."):
            self.assertEqual(bluesky.facets(text), [], text)

    def test_a_straight_quote_closes_only_what_it_opened(self):
        for text, url in (("Read 'https://example.com/path's notes", "https://example.com/path"),
                          ("see https://example.com/O'Brien.", "https://example.com/O'Brien")):
            (facet,) = bluesky.facets(text)
            self.assertEqual(facet["features"][0]["uri"], url, text)

    def test_only_the_record_can_leave_a_key_unknown(self):
        args = {"text": "hi", "media": ["a.png"], "media_sha256": [digest(PNG)]}
        for part in ("createSession", "uploadBlob"):
            self.network([(part, TimeoutError())] + BSKY_ROUTES)
            self.assertEqual(self.post("bluesky_post", **args)["state"], "not_started", part)
        self.network([("createRecord", http(400))] + BSKY_ROUTES)
        self.assertEqual(self.post("bluesky_post", **args)["state"], "failed")
        other = reply({"uri": "at://did:plc:other/app.bsky.feed.post/1"})
        for number, answer in enumerate((TimeoutError(), http(500), reply({}), other)):
            self.network([("createRecord", answer)] + BSKY_ROUTES)
            with self.assertRaises(server.Uncertain):
                self.post("bluesky_post", f"lost{number}", text="hi")
            self.assertEqual(self.post("bluesky_post", f"lost{number}", text="hi")["state"],
                             "unknown")

    def test_a_missing_session_or_blob_posts_nothing(self):
        def call():
            return self.post("bluesky_post", text="hi", media=["a.png"],
                             media_sha256=[digest(PNG)])

        for part, answer in (("createSession", reply({"did": DID})),
                             ("uploadBlob", reply({})),
                             ("uploadBlob", reply({"blob": "cid"})),
                             ("uploadBlob", reply([1])),
                             ("uploadBlob", (reply()[0], b"<html>"))):
            self.stops([(part, answer)] + BSKY_ROUTES, bluesky.RECORD, call)
        self.network(BSKY_ROUTES)
        self.assertEqual(call()["state"], "published")

    def test_another_accounts_password_uploads_nothing(self):
        self.network(BSKY_ROUTES)
        result = self.post("bluesky_post", text="hi", did="did:plc:other",
                           media=["a.png"], media_sha256=[digest(PNG)])
        self.assertEqual(result["state"], "not_started")
        self.assertEqual(len(self.sent), 1)

    def test_bad_posts_send_nothing(self):
        self.network([])
        image = {"media": ["a.png"], "media_sha256": [digest(PNG)]}
        for number, fields in enumerate((
                {"text": ""}, {"text": "x" * 3001}, {"text": "hi", "did": "duck.example"},
                {"text": "hi", "media": ["v.mp4"], "media_sha256": [digest(MP4)]},
                {"text": "hi", "media_alt": ["x"], **image, "media_sha256": []},
                {"text": "hi", "media_alt": [], **image})):
            result = self.post("bluesky_post", f"b{number}", **fields)
            self.assertEqual(result["state"], "not_started", fields)
        self.assertEqual(self.sent, [])


    def test_an_address_that_cannot_be_parsed_is_not_linked(self):
        # urlsplit raises on a host that normalizes into a separator.
        self.assertEqual(bluesky.facets("see https://a\u2100b.example.com"), [])


class X(Network):
    def test_media_goes_up_and_one_post_is_made(self):
        self.network(X_ROUTES)
        args = {"text": "hi #duck", "media": ["v.mp4"], "media_sha256": [digest(MP4)]}
        first = self.post("x_post", **args)
        self.assertEqual(first, {"state": "published", "remote_id": "123",
                                 "url": "https://x.com/i/status/123"})
        self.assertEqual(self.post("x_post", **args), first)
        self.assertEqual(len(self.sent), 6)
        self.assertIn(MP4, self.sent[2][3])
        self.assertEqual(json.loads(self.sent[-1][3]),
                         {"text": "hi #duck", "media": {"media_ids": ["900"]}})

    def test_only_the_post_itself_can_leave_a_key_unknown(self):
        args = {"text": "hi", "media": ["a.png"], "media_sha256": [digest(PNG)]}
        for part in ("initialize", "/append", "/finalize"):
            self.network([(part, TimeoutError())] + X_ROUTES)
            self.assertEqual(self.post("x_post", **args)["state"], "not_started", part)
        self.network([("/2/tweets", http(403))] + X_ROUTES)
        self.assertEqual(self.post("x_post", **args)["state"], "failed")
        for number, answer in enumerate((TimeoutError(), http(500), reply({}), reply(None))):
            self.network([("/2/tweets", answer)] + X_ROUTES)
            with self.assertRaises(server.Uncertain):
                self.post("x_post", f"lost{number}", text="hi")
            self.assertEqual(self.post("x_post", f"lost{number}", text="hi")["state"], "unknown")
            self.assertEqual(len(self.sent), 2)

    def test_a_malformed_processing_reply_leaves_the_key_free(self):
        args = {"text": "hi", "media": ["v.mp4"], "media_sha256": [digest(MP4)]}
        for delay in ("soon", None, [1], {}):
            bad = reply({"data": {"processing_info": {"state": "pending",
                                                      "check_after_secs": delay}}})
            self.network([("/finalize", bad)] + X_ROUTES)
            self.assertEqual(self.post("x_post", **args)["state"], "not_started", delay)
            self.assertNotIn(x.POSTS, [s[1] for s in self.sent])
        self.network(X_ROUTES)
        self.assertEqual(self.post("x_post", **args)["state"], "published")

    def test_media_that_x_does_not_take_or_finish_is_not_posted(self):
        def call():
            return self.post("x_post", text="hi", media=["v.mp4"], media_sha256=[digest(MP4)])

        unnamed = reply({"data": {"id": "../900"}})
        self.stops([("initialize", unnamed)] + X_ROUTES, x.POSTS, call)
        self.assertFalse([s for s in self.sent if "/append" in s[1]])
        for state in ("failed", "pending"):
            info = reply({"data": {"processing_info": {"state": state}}})
            self.stops([("/finalize", info), ("command=STATUS", info)] + X_ROUTES,
                       x.POSTS, call)
            asked = [s for s in self.sent if "command=STATUS" in s[1]]
            self.assertEqual(len(asked), 0 if state == "failed" else x.POLL_LIMIT, state)

    def test_a_file_edited_after_the_check_is_not_what_goes_up(self):
        self.network(X_ROUTES)
        fake = server.send

        def edit(method, url, headers, body):
            (self.root / "media/v.mp4").write_bytes(MP4[::-1])
            return fake(method, url, headers, body)

        with mock.patch.object(server, "send", edit):
            result = self.post("x_post", text="hi", media=["v.mp4"], media_sha256=[digest(MP4)])
        self.assertEqual(result["state"], "published")
        self.assertIn(MP4, self.sent[2][3])

    def test_another_users_token_uploads_nothing(self):
        self.network([("users/me", reply({"data": {"id": "43"}}))] + X_ROUTES)
        result = self.post("x_post", text="hi", media=["a.png"], media_sha256=[digest(PNG)])
        self.assertEqual(result["state"], "not_started")
        self.assertEqual([s[1] for s in self.sent], [x.ME])

    def test_an_empty_user_id_never_matches_an_unreadable_identity(self):
        for body in ({}, {"data": {}}, {"data": {"id": 42}}, None):
            self.network([("users/me", reply(body))] + X_ROUTES)
            for number, user in enumerate(("", "42")):
                result = self.post("x_post", f"e{number}", text="hi", user_id=user)
                self.assertEqual(result["state"], "not_started", (body, user))
            self.assertNotIn(x.POSTS, [s[1] for s in self.sent])

    def test_a_reply_names_the_post_it_answers(self):
        self.network(X_ROUTES)
        self.assertEqual(self.post("x_post", text="hi", reply_to="7")["state"], "published")
        self.assertEqual(json.loads(self.sent[-1][3]),
                         {"text": "hi", "reply": {"in_reply_to_tweet_id": "7"}})

    def test_an_answer_naming_no_post_id_is_unknown(self):
        self.network([("/2/tweets", reply({"data": {"id": "../1"}}))] + X_ROUTES)
        with self.assertRaises(server.Uncertain):
            self.post("x_post", text="hi")
        self.assertEqual(self.post("x_post", text="hi")["state"], "unknown")

    def test_bad_posts_send_nothing(self):
        (self.root / "media/a.bmp").write_bytes(PNG)
        self.network([])
        for fields in (
            {"text": ""},
            {"text": "t", "media": ["a.bmp"], "media_sha256": [digest(PNG)]},
            {"text": "t", "media": ["a.png"], "media_sha256": []},
            {"text": "t", "media": ["a.png"], "media_sha256": ["0" * 64]},
            {"text": "t", "media": ["a.png", "v.mp4"], "media_sha256": [digest(PNG), digest(MP4)]},
            {"text": "t", "reply_to": "../1"},
        ):
            self.assertEqual(self.post("x_post", **fields)["state"], "not_started", fields)
        self.assertEqual(self.sent, [])


SHARE = reply(None, x_restli_id="urn:li:share:77")


class LinkedIn(Network):
    def routes(self):
        half = len(MP4) // 2
        parts = [{"firstByte": a, "lastByte": b, "uploadUrl": f"https://www.linkedin.com/up/{a}"}
                 for a, b in ((0, half - 1), (half, len(MP4) - 1))]
        return [
            ("images?action", reply({"value": {
                "image": "urn:li:image:I1", "uploadUrl": "https://www.linkedin.com/up/i"}})),
            ("videos?action=initialize", reply({"value": {
                "video": "urn:li:video:V1", "uploadInstructions": parts, "uploadToken": "t"}})),
            ("/up/", reply(None, ETag='"tag"')),
            ("action=finalize", reply({})),
            ("videos/urn", reply({"status": "AVAILABLE"})),
            ("/rest/posts", SHARE),
        ]

    def test_text_is_escaped_and_hashtags_are_kept(self):
        self.network(self.routes())
        result = self.post("linkedin_post", text="a (b) @c #duck # d_e")
        self.assertEqual(result["remote_id"], "urn:li:share:77")
        body = json.loads(self.sent[-1][3])
        self.assertEqual(body["commentary"], "a \\(b\\) \\@c #duck \\# d\\_e")
        self.assertEqual(body["author"], "urn:li:organization:5")
        self.assertEqual(self.sent[-1][2]["Linkedin-Version"], linkedin.VERSION)

    def test_an_image_and_a_video_are_attached(self):
        for number, (name, data, urn) in enumerate((("a.png", PNG, "urn:li:image:I1"),
                                                    ("v.mp4", MP4, "urn:li:video:V1"))):
            self.network(self.routes())
            result = self.post("linkedin_post", f"m{number}", text="hi", media=[name],
                               media_sha256=[digest(data)])
            self.assertEqual(result["state"], "published", result)
            uploaded = b"".join(s[3] for s in self.sent if "/up/" in s[1])
            self.assertEqual(uploaded, data)
            self.assertEqual(json.loads(self.sent[-1][3])["content"]["media"]["id"], urn)

    def test_a_video_edited_after_the_check_is_not_what_goes_up(self):
        self.network(self.routes())
        fake = server.send

        def edit(method, url, headers, body):
            (self.root / "media/v.mp4").write_bytes(MP4[::-1])
            return fake(method, url, headers, body)

        with mock.patch.object(server, "send", edit):
            result = self.post("linkedin_post", text="hi", media=["v.mp4"],
                               media_sha256=[digest(MP4)])
        self.assertEqual(result["state"], "published")
        self.assertEqual(b"".join(s[3] for s in self.sent if "/up/" in s[1]), MP4)

    def test_hashtags_with_punctuation(self):
        for text, sent in (("#rust2026", "#rust2026"), ("#prof_rod", "#prof\\_rod"),
                           ("#a-b.", "#a-b."), ("C# (x)", "C\\# \\(x\\)")):
            self.assertEqual(linkedin.commentary(text), sent)

    def test_the_token_goes_to_no_other_host(self):
        elsewhere = reply({"value": {"image": "urn:li:image:I1",
                                     "uploadUrl": "https://linkedin.com.example.org/up"}})
        self.network([("images?action", elsewhere)] + self.routes())
        result = self.post("linkedin_post", text="hi", media=["a.png"],
                           media_sha256=[digest(PNG)])
        self.assertEqual(result["state"], "not_started")
        self.assertEqual(len(self.sent), 1)

    def test_an_upload_that_linkedin_garbles_is_not_posted(self):
        def call():
            return self.post("linkedin_post", text="hi", media=["v.mp4"],
                             media_sha256=[digest(MP4)])

        def parts(*instructions):
            return ("videos?action=initialize", reply({"value": {
                "video": "urn:li:video:V1", "uploadInstructions": list(instructions)}}))

        def part(first, last):
            return {"firstByte": first, "lastByte": last,
                    "uploadUrl": "https://www.linkedin.com/up/0"}

        end = len(MP4) - 1
        # Instructions that do not fit the file: none of it is sent.
        unnamed = reply({"value": {"video": "V1", "uploadInstructions": [part(0, end)]}})
        for route in (parts(), parts("part"), parts(part(1, end)), parts(part(0, end + 1)),
                      parts(part(0, str(end))), ("videos?action=initialize", unnamed)):
            self.stops([route] + self.routes(), f"{linkedin.API}/posts", call)
            self.assertFalse([s for s in self.sent if "/up/" in s[1]], route)
        for route in (parts(part(0, end - 1)), ("/up/", reply()),
                      ("videos/urn", reply({"status": "PROCESSING_FAILED"})),
                      ("videos/urn", reply({"status": "PROCESSING"}))):
            self.stops([route] + self.routes(), f"{linkedin.API}/posts", call)
        asked = [s for s in self.sent if "videos/urn" in s[1]]
        self.assertEqual(len(asked), linkedin.POLL_LIMIT)
        self.network(self.routes())
        self.assertEqual(call()["state"], "published")

    def test_a_changed_author_setting_sends_nothing(self):
        self.network([])
        with mock.patch.dict(os.environ, {"LINKEDIN_AUTHOR": "urn:li:organization:6"}):
            self.assertEqual(self.post("linkedin_post", text="hi")["state"], "not_started")
        self.assertEqual(self.sent, [])

    def test_a_title_names_a_video_and_describes_an_image(self):
        for number, (name, data, field) in enumerate((("a.png", PNG, "altText"),
                                                      ("v.mp4", MP4, "title"))):
            self.network(self.routes())
            result = self.post("linkedin_post", f"t{number}", text="hi", media=[name],
                               media_sha256=[digest(data)], title="a duck")
            self.assertEqual(result["state"], "published", result)
            item = json.loads(self.sent[-1][3])["content"]["media"]
            self.assertEqual(item.get(field), "a duck", item)
            self.assertEqual(sorted(item), sorted(("id", field)))

    def test_bad_posts_send_nothing(self):
        (self.root / "media/a.webp").write_bytes(PNG)
        self.network([])
        for number, fields in enumerate((
                {"text": ""},
                {"text": "t", "author": "urn:li:company:5"},
                {"text": "t", "media": ["a.webp"], "media_sha256": [digest(PNG)]})):
            # The author setting matches, so only the refusal under test stops it.
            author = fields.get("author", "urn:li:organization:5")
            with mock.patch.dict(os.environ, {"LINKEDIN_AUTHOR": author}):
                result = self.post("linkedin_post", f"b{number}", **fields)
            self.assertEqual(result["state"], "not_started", fields)
        self.assertEqual(self.sent, [])

    def test_an_unnamed_post_is_unknown(self):
        self.network([("/rest/posts", reply(None))])
        with self.assertRaises(server.Uncertain):
            self.post("linkedin_post", text="hi")
        self.assertEqual(self.post("linkedin_post", text="hi")["state"], "unknown")


class Instagram(Network):
    ROUTES = [
        ("upload_type", reply({"id": "55", "uri": "https://rupload.facebook.com/u/55"})),
        ("rupload", reply({"success": True})),
        ("status_code", reply({"status_code": "FINISHED"})),
        ("media_publish", reply({"id": "66"})),
        ("shortcode", reply({"shortcode": "DEaB3xYz9Qk"})),
    ]

    def reel(self, key="k1"):
        return self.post("instagram_publish", key, kind="reel", caption="hi", media=["v.mp4"],
                         media_sha256=[digest(MP4)])

    def test_a_reel_is_published_once_with_its_shortcode(self):
        self.network(self.ROUTES)
        first = self.reel()
        self.assertEqual(first, {"state": "published", "remote_id": "66",
                                 "shortcode": "DEaB3xYz9Qk"})
        self.assertEqual(self.reel(), first)
        self.assertEqual(len(self.sent), 5)
        self.assertEqual(self.sent[1][3], MP4)

    def test_before_publish_nothing_is_sent_and_after_it_is_published(self):
        for part, answer in (("rupload", TimeoutError()),
                             ("status_code", reply({"status_code": "ERROR"}))):
            self.network([(part, answer)] + self.ROUTES)
            self.assertEqual(self.reel()["state"], "not_started", part)
        self.network([("shortcode", TimeoutError())] + self.ROUTES)
        self.assertEqual(self.reel(), {"state": "published", "remote_id": "66"})
        self.network([("media_publish", TimeoutError())] + self.ROUTES)
        with self.assertRaises(server.Uncertain):
            self.reel("k2")

    def test_a_video_edited_after_the_check_is_not_what_goes_up(self):
        self.network(self.ROUTES)
        fake = server.send

        def edit(method, url, headers, body):
            (self.root / "media/v.mp4").write_bytes(MP4[::-1])
            return fake(method, url, headers, body)

        with mock.patch.object(server, "send", edit):
            self.assertEqual(self.reel()["state"], "published")
        self.assertEqual(self.sent[1][3], MP4)

    def test_a_video_instagram_does_not_take_or_finish_is_not_published(self):
        publishes = f"{instagram.GRAPH}/17/media_publish"
        address = "https://rupload.facebook.com/u/55"
        for body in ({"uri": address}, {"id": "../55", "uri": address}, {"id": "55"},
                     {"id": "55", "uri": "https://facebook.com.example.org/u/55"},
                     {"id": "55", "uri": "http://rupload.facebook.com/u/55"}):
            self.stops([("upload_type", reply(body))] + self.ROUTES, publishes, self.reel)
            self.assertEqual(len(self.sent), 1, body)
        self.stops([("rupload", reply({"success": "true"}))] + self.ROUTES,
                   publishes, self.reel)
        waiting = reply({"status_code": "IN_PROGRESS"})
        self.stops([("status_code", waiting)] + self.ROUTES, publishes, self.reel)
        asked = [s for s in self.sent if "status_code" in s[1]]
        self.assertEqual(len(asked), instagram.POLL_LIMIT)

    def test_a_changed_user_setting_sends_nothing(self):
        self.network([])
        with mock.patch.dict(os.environ, {"INSTAGRAM_USER_ID": "18"}):
            self.assertEqual(self.reel()["state"], "not_started")
        self.assertEqual(self.sent, [])

    def test_the_shipped_policy_denies_the_other_networks(self):
        policy = (HERE / "chaperone.yaml").read_text()
        for tool in ("x_post", "linkedin_post", "instagram_publish", "bluesky_post"):
            self.assertIn(f"  {tool}:\n    mode: deny\n", policy)

    def test_a_reel_that_is_not_one_mp4_sends_nothing(self):
        self.network([])
        for number, (names, data) in enumerate(((["a.png"], [PNG]), ([], []))):
            result = self.post("instagram_publish", f"n{number}", kind="reel", caption="x",
                               media=names, media_sha256=[digest(d) for d in data])
            self.assertEqual(result["state"], "not_started", names)
        self.assertEqual(self.sent, [])

    def test_a_publish_answer_naming_no_post_id_is_unknown(self):
        self.network([("media_publish", reply({"id": "../66"}))] + self.ROUTES)
        with self.assertRaises(server.Uncertain):
            self.reel()
        self.assertEqual(self.reel()["state"], "unknown")

    def test_a_shortcode_that_is_not_one_is_left_out(self):
        self.network([("shortcode", reply({"shortcode": "../../x"}))] + self.ROUTES)
        self.assertEqual(self.reel(), {"state": "published", "remote_id": "66"})

    def test_images_are_not_built(self):
        self.network([])
        result = self.post("instagram_publish", kind="image", caption="x", media=["a.png"],
                           media_sha256=[digest(PNG)])
        self.assertEqual(result["state"], "not_started")


if __name__ == "__main__":
    unittest.main()
