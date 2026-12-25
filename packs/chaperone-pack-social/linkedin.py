"""LinkedIn: a post with no media, one image or one video. Media is uploaded
first, and nothing is public until the post itself is created."""

import json
import os
from pathlib import PurePosixPath
import re
import time
import urllib.parse

API = "https://api.linkedin.com/rest"
# The newest version LinkedIn's pages showed when this was written.
VERSION = "202611"
IMAGES = (".png", ".jpg", ".jpeg", ".gif")
MAX_IMAGE = 20 * 1024 * 1024
MAX_VIDEO = 500 * 1024 * 1024
POLL_LIMIT = 60
POLL_SECONDS = 5


def commentary(text):
    """The text as LinkedIn's little text format reads it literally, keeping
    hashtags. Unescaped, its reserved characters are taken as markup."""
    return re.sub(r"[\\|{}@\[\]()<>*_~]|#(?!\w)", lambda found: "\\" + found.group(), text)


def upload_address(s, url):
    target = urllib.parse.urlsplit(url)
    if target.scheme != "https" or not (target.hostname or "").endswith(".linkedin.com"):
        raise s.NotSent("LinkedIn gave no upload address on linkedin.com")
    return url


def initialize(s, headers, kind, request):
    answer = s.step("POST", f"{API}/{kind}s?action=initializeUpload", dict(headers, **s.JSON),
                    json.dumps({"initializeUploadRequest": request}).encode())
    urn = s.field(answer, "value", kind)
    if not re.fullmatch(rf"urn:li:{kind}:[A-Za-z0-9_-]+", urn):
        raise s.NotSent(f"LinkedIn returned no {kind}")
    return urn, answer["value"]


def image(s, headers, owner, file, size, sha256):
    urn, value = initialize(s, headers, "image", {"owner": owner})
    data = b"".join(s.blocks(file, size, sha256, 1024 * 1024))
    s.raw("PUT", upload_address(s, str(value.get("uploadUrl"))),
          {"Authorization": headers["Authorization"],
           "Content-Type": "application/octet-stream"}, data)
    return urn


def video(s, headers, owner, file, size, sha256):
    urn, value = initialize(s, headers, "video", {
        "owner": owner, "fileSizeBytes": size,
        "uploadCaptions": False, "uploadThumbnail": False})
    parts, at, seen = [], 0, s.Hash()
    for part in value.get("uploadInstructions") or []:
        if not isinstance(part, dict):
            raise s.NotSent("LinkedIn's upload parts are unreadable")
        first, last = part.get("firstByte"), part.get("lastByte")
        if first != at or not isinstance(last, int) or not at <= last < size:
            raise s.NotSent("LinkedIn's upload parts do not follow the file")
        data = file.read(last - first + 1)
        seen.update(data)
        at = last + 1
        headers_back, _ = s.raw("PUT", upload_address(s, str(part.get("uploadUrl"))),
                                {"Content-Type": "application/octet-stream"}, data)
        tag = (headers_back.get("ETag") or "").strip('"')
        if not tag:
            raise s.NotSent("a part came back without an ETag")
        parts.append(tag)
    if at != size or seen.hexdigest() != sha256:
        raise s.NotSent("the video changed or was not all uploaded")
    s.raw("POST", f"{API}/videos?action=finalizeUpload", dict(headers, **s.JSON), json.dumps({
        "finalizeUploadRequest": {"video": urn, "uploadToken": value.get("uploadToken", ""),
                                  "uploadedPartIds": parts}}).encode())
    for _ in range(POLL_LIMIT):
        status = s.step("GET", f"{API}/videos/{urllib.parse.quote(urn, safe='')}",
                        headers, None).get("status")
        if status == "AVAILABLE":
            return urn
        if status == "PROCESSING_FAILED":
            break
        time.sleep(POLL_SECONDS)
    raise s.NotSent("LinkedIn did not finish processing the video")


def tools(s):
    fields = {"account": s.TEXT, "idempotency_key": s.TEXT, "author": s.TEXT, "text": s.TEXT,
              "media": s.TEXTS, "media_sha256": s.TEXTS, "title": s.TEXT}
    optional = ("media", "media_sha256", "title")

    def linkedin_post(args):
        s.check_fields(args, fields, optional)
        names, hashes = s.paired(args, 1)
        suffix = PurePosixPath(names[0]).suffix.lower() if names else ""
        if names and suffix != ".mp4" and suffix not in IMAGES:
            raise s.NotSent("media must be png, jpeg, gif or mp4")
        if not args["text"]:
            raise s.NotSent("the post is empty")
        # The author is in the call, so the approver sees where it goes; LinkedIn
        # refuses a token that may not post as that author.
        author = args["author"]
        if not re.fullmatch(r"urn:li:(person|organization):[A-Za-z0-9_-]+", author):
            raise s.NotSent("author must be a person or organization URN")
        if author != os.environ.get("LINKEDIN_AUTHOR"):
            raise s.NotSent("this server is not set up for that author")
        version = os.environ.get("LINKEDIN_VERSION", VERSION)
        def prepare(opened):
            media = names and s.approved_media(
                opened, names[0], hashes[0], MAX_VIDEO if suffix == ".mp4" else MAX_IMAGE)
            headers = dict(s.bearer(args["account"], "LINKEDIN_ACCESS_TOKEN"), **{
                "Linkedin-Version": version, "X-Restli-Protocol-Version": "2.0.0"})

            def run():
                body = {
                    "author": author, "commentary": commentary(args["text"]),
                    "visibility": "PUBLIC", "lifecycleState": "PUBLISHED",
                    "isReshareDisabledByAuthor": False,
                    "distribution": {"feedDistribution": "MAIN_FEED", "targetEntities": [],
                                     "thirdPartyDistributionChannels": []},
                }
                if media:
                    make = video if suffix == ".mp4" else image
                    item = {"id": make(s, headers, author, *media, hashes[0])}
                    if "title" in args:
                        item["title" if suffix == ".mp4" else "altText"] = args["title"]
                    body["content"] = {"media": item}
                back, _ = s.final(f"{API}/posts", dict(headers, **s.JSON),
                                  json.dumps(body).encode())
                post = back.get("x-restli-id") or ""
                if not re.fullmatch(r"urn:li:(share|ugcPost):[0-9]+", post):
                    raise s.Uncertain("the answer names no post")
                return {"state": "published", "remote_id": post,
                        "url": f"https://www.linkedin.com/feed/update/{post}/"}

            return run

        return s.publish("linkedin_post", args, ("idempotency_key", "media"), prepare)

    return {"linkedin_post": (linkedin_post, "Post to LinkedIn.", fields,
                              [n for n in fields if n not in optional])}
