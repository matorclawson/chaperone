"""Bluesky: a post with up to four images. Images are uploaded first, and nothing
is public until the post record itself is created."""

from datetime import datetime, timezone
import json
from pathlib import PurePosixPath
import re

# Only this host: the app password goes to it.
HOST = "https://bsky.social/xrpc/"
SESSION = HOST + "com.atproto.server.createSession"
BLOB = HOST + "com.atproto.repo.uploadBlob"
RECORD = HOST + "com.atproto.repo.createRecord"
IMAGES = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp"}
# The limits of the app.bsky.feed.post and app.bsky.embed.images lexicons. The
# 300-grapheme limit on text is left to the server.
MAX_IMAGE = 2_000_000
MAX_TEXT = 3000
DID = re.compile(r"did:[a-z]+:[A-Za-z0-9._:-]{1,200}")
LINK = re.compile(r"https?://[^\s<>\"]+")


def facets(text):
    """A link annotation for each URL, so that it can be clicked. Offsets are bytes."""
    found = []
    for match in LINK.finditer(text):
        uri = match.group().rstrip(".,;:!?'")
        # A closing bracket belongs to the sentence unless the URL opened it.
        while uri.endswith(")") and uri.count(")") > uri.count("("):
            uri = uri[:-1].rstrip(".,;:!?'")
        start = len(text[:match.start()].encode())
        found.append({"index": {"byteStart": start, "byteEnd": start + len(uri.encode())},
                      "features": [{"$type": "app.bsky.richtext.facet#link", "uri": uri}]})
    return found


def tools(s):
    fields = {"account": s.TEXT, "idempotency_key": s.TEXT, "did": s.TEXT, "text": s.TEXT,
              "media": s.TEXTS, "media_sha256": s.TEXTS, "media_alt": s.TEXTS}
    optional = ("media", "media_sha256", "media_alt")

    def bluesky_post(args):
        s.check_fields(args, fields, optional)
        names, hashes = s.paired(args, 4)
        alts = args.get("media_alt", [""] * len(names))
        if len(alts) != len(names) or not all(isinstance(alt, str) for alt in alts):
            raise s.NotSent("give one media_alt for each media, or none")
        kinds = [IMAGES.get(PurePosixPath(name).suffix.lower()) for name in names]
        if None in kinds:
            raise s.NotSent("media must be png, jpeg or webp")
        if not args["text"] and not names:
            raise s.NotSent("the post is empty")
        if len(args["text"].encode()) > MAX_TEXT:
            raise s.NotSent("the text is too long")
        if not DID.fullmatch(args["did"]):
            raise s.NotSent("did is not an account id")

        def prepare(opened):
            files = [s.approved_media(opened, name, sha256, MAX_IMAGE)
                     for name, sha256 in zip(names, hashes)]
            login = {"identifier": s.secret(args["account"], "BLUESKY_IDENTIFIER"),
                     "password": s.secret(args["account"], "BLUESKY_APP_PASSWORD")}
            session = s.step("POST", SESSION, s.JSON, json.dumps(login).encode())
            # The password decides where a post goes, so ask whose it is.
            if s.field(session, "did") != args["did"]:
                raise s.NotSent("the password is not for the approved did")
            token = s.field(session, "accessJwt")
            if not token:
                raise s.NotSent("Bluesky returned no session")
            auth = {"Authorization": f"Bearer {token}"}

            def run():
                images = []
                for (file, size), sha256, mime, alt in zip(files, hashes, kinds, alts):
                    data = b"".join(s.blocks(file, size, sha256, MAX_IMAGE))
                    answer = s.step("POST", BLOB, dict(auth, **{"Content-Type": mime}), data)
                    blob = answer.get("blob")
                    if not isinstance(blob, dict):
                        raise s.NotSent("Bluesky returned no blob")
                    images.append({"image": blob, "alt": alt})
                record = {"$type": "app.bsky.feed.post", "text": args["text"],
                          "createdAt": datetime.now(timezone.utc).isoformat()}
                if links := facets(args["text"]):
                    record["facets"] = links
                if images:
                    record["embed"] = {"$type": "app.bsky.embed.images", "images": images}
                _, answer = s.final(RECORD, dict(auth, **s.JSON), json.dumps(
                    {"repo": args["did"], "collection": "app.bsky.feed.post",
                     "record": record}).encode())
                uri = s.confirmed(answer, "uri")
                prefix = f"at://{args['did']}/app.bsky.feed.post/"
                post = uri.removeprefix(prefix)
                if post == uri or not re.fullmatch(r"[A-Za-z0-9._~-]{1,64}", post):
                    raise s.Uncertain("the answer names no post of this account")
                return {"state": "published", "remote_id": uri,
                        "url": f"https://bsky.app/profile/{args['did']}/post/{post}"}

            return run

        return s.publish("bluesky_post", args, ("idempotency_key", "media"), prepare)

    return {"bluesky_post": (bluesky_post, "Post to Bluesky.", fields,
                             [n for n in fields if n not in optional])}
