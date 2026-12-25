"""Instagram: a Reel from a local file. The file goes into a container that is
public only once it is published. Images and carousels need a public URL and are
not built."""

import json
import os
from pathlib import PurePosixPath
import re
import time
import urllib.parse

GRAPH = "https://graph.facebook.com/v27.0"
MAX_VIDEO = 1024 * 1024 * 1024
POLL_LIMIT = 60
POLL_SECONDS = 5
ID = re.compile(r"[0-9]{1,32}")


def container(s, auth, user, caption, file, size, sha256):
    """A container that holds the video and has finished processing."""
    form = urllib.parse.urlencode(
        {"media_type": "REELS", "upload_type": "resumable", "caption": caption}).encode()
    made = s.step("POST", f"{GRAPH}/{user}/media?upload_type=resumable",
                  dict(auth, **{"Content-Type": "application/x-www-form-urlencoded"}), form)
    item, address = s.field(made, "id"), str(made.get("uri"))
    target = urllib.parse.urlsplit(address)
    if not ID.fullmatch(item) or (target.scheme, target.hostname) != (
            "https", "rupload.facebook.com"):
        raise s.NotSent("Instagram returned no container")
    sent = s.step("POST", address, dict(auth, **{
        "offset": "0", "file_size": str(size), "Content-Length": str(size),
        "Content-Type": "application/octet-stream",
    }), s.Checked(file, size, sha256, s.NotSent))
    if sent.get("success") is not True:
        raise s.NotSent("Instagram did not take the video")
    for _ in range(POLL_LIMIT):
        status = s.step("GET", f"{GRAPH}/{item}?fields=status_code", auth, None).get("status_code")
        if status == "FINISHED":
            return item
        if status != "IN_PROGRESS":
            break
        time.sleep(POLL_SECONDS)
    raise s.NotSent("Instagram did not finish processing the video")


def tools(s):
    fields = {"account": s.TEXT, "idempotency_key": s.TEXT, "user_id": s.TEXT,
              "kind": {"type": "string", "enum": ["reel"]}, "caption": s.TEXT,
              "media": s.TEXTS, "media_sha256": s.TEXTS}

    def instagram_publish(args):
        s.check_fields(args, fields)
        if args["kind"] != "reel":
            raise s.NotSent("only reel is built; images need somewhere public to be hosted")
        names, hashes = s.paired(args, 1)
        if len(names) != 1 or PurePosixPath(names[0]).suffix.lower() != ".mp4":
            raise s.NotSent("a reel is one mp4 file")
        user = args["user_id"]
        if not ID.fullmatch(user) or user != os.environ.get("INSTAGRAM_USER_ID"):
            raise s.NotSent("this server is not set up for that user_id")

        def prepare(opened):
            media = s.approved_media(opened, names[0], hashes[0], MAX_VIDEO)
            token = s.secret(args["account"], "INSTAGRAM_ACCESS_TOKEN")
            auth = {"Authorization": f"OAuth {token}"}

            def run():
                item = container(s, auth, user, args["caption"], *media, hashes[0])
                _, answer = s.final(
                    f"{GRAPH}/{user}/media_publish",
                    dict(auth, **{"Content-Type": "application/x-www-form-urlencoded"}),
                    urllib.parse.urlencode({"creation_id": item}).encode())
                post = s.confirmed(answer, "id")
                if not ID.fullmatch(post):
                    raise s.Uncertain("the answer names no post")
                result = {"state": "published", "remote_id": post}
                # It is published by now, so failing to read this changes nothing.
                try:
                    code = s.step("GET", f"{GRAPH}/{post}?fields=shortcode", auth, None)
                    if re.fullmatch(r"[A-Za-z0-9_-]{5,20}", str(code.get("shortcode"))):
                        result["shortcode"] = code["shortcode"]
                except s.NotSent:
                    pass
                return result

            return run

        return s.publish("instagram_publish", args,
                         ("idempotency_key", "media"), prepare)

    return {"instagram_publish": (instagram_publish, "Publish a Reel.", fields, list(fields))}
