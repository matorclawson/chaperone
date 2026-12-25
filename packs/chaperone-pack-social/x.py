"""X: a post with up to four images or one video. Media is uploaded first, and
nothing is public until the post itself is created."""

import json
from pathlib import PurePosixPath
import re
import time
import urllib.parse

POSTS = "https://api.x.com/2/tweets"
ME = "https://api.x.com/2/users/me"
UPLOAD = "https://api.x.com/2/media/upload"
IMAGES = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp"}
MAX_IMAGE = 5 * 1024 * 1024
MAX_VIDEO = 512 * 1024 * 1024
CHUNK = 4 * 1024 * 1024
POLL_LIMIT = 60
MEDIA_ID = re.compile(r"[0-9]{1,32}")


def upload(s, auth, file, size, sha256, mime):
    """The media id of one uploaded file."""
    category = "tweet_video" if mime == "video/mp4" else "tweet_image"
    started = s.step("POST", f"{UPLOAD}/initialize", dict(auth, **s.JSON), json.dumps(
        {"media_type": mime, "total_bytes": size, "media_category": category}).encode())
    media_id = s.field(started, "data", "id")
    if not MEDIA_ID.fullmatch(media_id):
        raise s.NotSent("X returned no media id")
    for index, block in enumerate(s.blocks(file, size, sha256, CHUNK)):
        kind, body = s.multipart({"segment_index": index}, "media", block)
        s.step("POST", f"{UPLOAD}/{media_id}/append", dict(auth, **{"Content-Type": kind}), body)
    state = s.step("POST", f"{UPLOAD}/{media_id}/finalize", auth, b"")
    for _ in range(POLL_LIMIT):
        data = state.get("data")
        processing = data.get("processing_info") if isinstance(data, dict) else None
        if not processing or (isinstance(processing, dict)
                              and processing.get("state") == "succeeded"):
            return media_id
        if not isinstance(processing, dict) or processing.get("state") not in (
                "pending", "in_progress"):
            break
        time.sleep(min(max(int(processing.get("check_after_secs", 5)), 1), 30))
        query = urllib.parse.urlencode({"command": "STATUS", "media_id": media_id})
        state = s.step("GET", f"{UPLOAD}?{query}", auth, None)
    raise s.NotSent("X did not finish processing the media")


def tools(s):
    fields = {"account": s.TEXT, "idempotency_key": s.TEXT, "user_id": s.TEXT, "text": s.TEXT,
              "media": s.TEXTS, "media_sha256": s.TEXTS, "reply_to": s.TEXT}
    optional = ("media", "media_sha256", "reply_to")

    def x_post(args):
        s.check_fields(args, fields, optional)
        names, hashes = s.paired(args, 4)
        kinds = []
        for name in names:
            suffix = PurePosixPath(name).suffix.lower()
            if suffix != ".mp4" and suffix not in IMAGES:
                raise s.NotSent("media must be png, jpeg, webp or mp4")
            kinds.append("video/mp4" if suffix == ".mp4" else IMAGES[suffix])
        if "video/mp4" in kinds and len(kinds) > 1:
            raise s.NotSent("a video goes alone")
        if not args["text"] and not names:
            raise s.NotSent("the post is empty")
        # An unreadable identity reads as "", which must never match.
        if not MEDIA_ID.fullmatch(args["user_id"]):
            raise s.NotSent("user_id is not a user id")
        if "reply_to" in args and not MEDIA_ID.fullmatch(args["reply_to"]):
            raise s.NotSent("reply_to is not a post id")

        def prepare(opened):
            files = [s.approved_media(opened, name, sha256,
                                      MAX_VIDEO if kind == "video/mp4" else MAX_IMAGE)
                     for name, sha256, kind in zip(names, hashes, kinds)]
            auth = s.bearer(args["account"], "X_ACCESS_TOKEN")
            # The token decides where a post goes, so ask whose it is.
            if s.field(s.step("GET", ME, auth, None), "data", "id") != args["user_id"]:
                raise s.NotSent("the token is not for the approved user_id")

            def run():
                body = {"text": args["text"]}
                ids = [upload(s, auth, file, size, sha256, kind)
                       for (file, size), sha256, kind in zip(files, hashes, kinds)]
                if ids:
                    body["media"] = {"media_ids": ids}
                if "reply_to" in args:
                    body["reply"] = {"in_reply_to_tweet_id": args["reply_to"]}
                _, answer = s.final(POSTS, dict(auth, **s.JSON), json.dumps(body).encode())
                post = s.confirmed(answer, "data", "id")
                if not MEDIA_ID.fullmatch(post):
                    raise s.Uncertain("the answer names no post")
                return {"state": "published", "remote_id": post,
                        "url": f"https://x.com/i/status/{post}"}

            return run

        return s.publish("x_post", args, ("idempotency_key", "media"), prepare)

    return {"x_post": (x_post, "Post to X.", fields,
                       [n for n in fields if n not in optional])}
