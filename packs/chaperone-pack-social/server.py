"""Stdio MCP server that publishes, to run behind wrap-mcp. YouTube is here; X, LinkedIn,
Instagram and Bluesky are in the modules of those names.

A reply is a known outcome. When a video may have gone live and that cannot be
told, the server ends without replying, so the v2 receipt says `uncertain`.
"""

import contextlib
import hashlib
import http.client
import json
import os
from pathlib import Path, PurePosixPath
import re
import sqlite3
import stat
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request

import bluesky
import instagram
import ledger
import linkedin
import x

TOKEN = "https://oauth2.googleapis.com/token"
UPLOAD = "https://www.googleapis.com/upload/youtube/v3/videos"
THUMBNAILS = "https://www.googleapis.com/upload/youtube/v3/thumbnails/set"
CAPTIONS = "https://www.googleapis.com/upload/youtube/v3/captions"
# YouTube's limit for a thumbnail, and ours for a caption track.
MAX_THUMBNAIL = 2 * 1024 * 1024
MAX_CAPTIONS = 4 * 1024 * 1024
VIDEOS = "https://www.googleapis.com/youtube/v3/videos"
PLAYLIST_ITEMS = "https://www.googleapis.com/youtube/v3/playlistItems"
CHANNELS = "https://www.googleapis.com/youtube/v3/channels"
CHANNEL_ID = re.compile(r"UC[A-Za-z0-9_-]{22}")
SECURITY = "/usr/bin/security"
TIMEOUT = 300
# Set once the request that publishes is on its way.
PUBLISHING = False
SECRETS = ("YOUTUBE_CLIENT_ID", "YOUTUBE_CLIENT_SECRET", "YOUTUBE_REFRESH_TOKEN")


class NotSent(Exception):
    """Nothing can have been published."""


class Refused(Exception):
    """The network refused it."""


class Uncertain(Exception):
    """It may be live."""


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


OPENER = urllib.request.build_opener(NoRedirect)


def send(method, url, headers, body):
    """One request: (headers, body). Errors are raised as urllib raises them."""
    request = urllib.request.Request(url, data=body, method=method, headers=headers)
    with OPENER.open(request, timeout=TIMEOUT) as response:
        data = response.read(1024 * 1024)
        return response.headers, data


def refusal(error):
    """Whether an HTTP status says the request was turned down, not merely lost."""
    return 400 <= error.code < 500 and error.code not in (408, 429)


def secret(account, name):
    """From the environment, as `openpassword secret exec` sets it, or the Keychain."""
    value = os.environ.get(name)
    if value:
        return value
    found = subprocess.run(
        [SECURITY, "find-generic-password", "-s", f"ducktyper.{account}.{name}", "-w"],
        stdin=subprocess.DEVNULL, capture_output=True, text=True, check=False,
    )
    value = found.stdout.rstrip("\n")
    if found.returncode or not value:
        raise NotSent(f"no {name} for this account")
    return value


def access_token(account):
    client, key, refresh = (secret(account, name) for name in SECRETS)
    form = urllib.parse.urlencode({
        "grant_type": "refresh_token", "client_id": client,
        "client_secret": key, "refresh_token": refresh,
    }).encode()
    try:
        _, data = send("POST", TOKEN, {"Content-Type": "application/x-www-form-urlencoded"}, form)
        return json.loads(data)["access_token"]
    except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError):
        raise NotSent("could not get an access token") from None


def channel_token(args):
    """A token that is for the approved channel: the token decides where a call
    goes, so it is asked whose it is."""
    token = access_token(args["account"])
    answer = step("GET", f"{CHANNELS}?part=id&mine=true",
                  {"Authorization": f"Bearer {token}"}, None)
    items = answer.get("items")
    found = [field(item, "id") for item in items] if isinstance(items, list) else []
    # The whole answer, not the first page of a longer one.
    page = answer.get("pageInfo")
    whole = (isinstance(page, dict) and page.get("totalResults") == 1
             and "nextPageToken" not in answer and "prevPageToken" not in answer)
    if not whole or found != [args["channel_id"]]:
        raise NotSent("the token is not for the approved channel_id")
    return token


@contextlib.contextmanager
def media(name):
    """An open file under the media root, reached without following any link."""
    root = os.environ.get("CHAPERONE_MEDIA_ROOT")
    path = PurePosixPath(name)
    if not root or not os.path.isabs(root):
        raise NotSent("CHAPERONE_MEDIA_ROOT must be an absolute directory")
    if path.is_absolute() or not path.parts or any(p.startswith(".") for p in path.parts):
        raise NotSent("the path must be relative, with no hidden names or `..`")
    try:
        fd = os.open(Path(root).resolve(), os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            for index, part in enumerate(path.parts):
                last = index == len(path.parts) - 1
                flags = os.O_RDONLY | os.O_NOFOLLOW | (os.O_NONBLOCK if last else os.O_DIRECTORY)
                parent, fd = fd, os.open(part, flags, dir_fd=fd)
                os.close(parent)
            found = os.fstat(fd)
            if not stat.S_ISREG(found.st_mode) or found.st_nlink != 1:
                raise NotSent("the media must be a file with one name")
            file = os.fdopen(fd, "rb", closefd=False)
        except BaseException:
            os.close(fd)
            raise
    except OSError:
        raise NotSent("cannot open the media; links are refused") from None
    try:
        with file:
            yield file, found.st_size
    finally:
        os.close(fd)


class Checked:
    """A file to send that must still match its hash when the last bytes are due.

    The last block is held back if it changed since it was first checked. Part
    has been sent by then, so the outcome is not known.
    """

    def __init__(self, file, size, sha256, changed=Uncertain):
        self.file, self.left, self.sha256, self.changed = file, size, sha256, changed
        self.hash = hashlib.sha256()

    def read(self, amount=65536):
        if not self.left:
            return b""
        block = self.file.read(min(amount if amount > 0 else self.left, self.left))
        self.hash.update(block)
        self.left -= len(block)
        if not block or (not self.left and self.hash.hexdigest() != self.sha256):
            raise self.changed("the video changed during the upload")
        return block


def approved(opened, file, size, sha256):
    """A private copy of the approved file, or a refusal before anything is sent.

    What is uploaded is the copy, which has no name, so a later change to the
    file cannot reach the network.
    """
    if not size:
        raise NotSent("the media is empty")
    found, left = hashlib.sha256(), size
    try:
        copy = opened.enter_context(tempfile.TemporaryFile())
        while left and (block := file.read(min(1024 * 1024, left))):
            copy.write(block)
            found.update(block)
            left -= len(block)
        copy.seek(0)
    except OSError:
        raise NotSent("cannot make a copy of the media") from None
    if left or found.hexdigest() != sha256:
        raise NotSent("the media is not the one that was approved")
    return copy


# What the other networks' modules use, besides the above.
Hash = hashlib.sha256
JSON = {"Content-Type": "application/json"}


def raw(method, url, headers, body):
    """A step that publishes nothing: whatever goes wrong, nothing was sent."""
    try:
        return send(method, url, headers, body)
    except urllib.error.HTTPError as error:
        raise NotSent(f"HTTP {error.code} from {urllib.parse.urlsplit(url).hostname}") from None
    except (OSError, http.client.HTTPException):
        raise NotSent(f"cannot reach {urllib.parse.urlsplit(url).hostname}") from None


def step(method, url, headers, body):
    """`raw`, for an answer that must be a JSON object."""
    _, data = raw(method, url, headers, body)
    try:
        answer = json.loads(data) if data else {}
    except ValueError:
        raise NotSent("an answer is not JSON") from None
    if not isinstance(answer, dict):
        raise NotSent("an answer is not a JSON object")
    return answer


def field(answer, *path):
    for name in path:
        answer = answer.get(name) if isinstance(answer, dict) else None
    return answer if isinstance(answer, str) else ""


def final(url, headers, body):
    """The one request that publishes."""
    global PUBLISHING
    PUBLISHING = True
    try:
        return send("POST", url, headers, body)
    except urllib.error.HTTPError as error:
        if refusal(error):
            raise Refused(f"http_{error.code}") from None
        raise Uncertain(f"HTTP {error.code} to the post") from None
    except (OSError, http.client.HTTPException):
        raise Uncertain("no answer to the post") from None


def confirmed(data, *path):
    """The id a successful publish names."""
    try:
        answer = json.loads(data)
    except ValueError:
        answer = None
    found = field(answer, *path)
    if not found:
        raise Uncertain("the answer to the post has no id")
    return found


def bearer(account, name):
    return {"Authorization": f"Bearer {secret(account, name)}"}


def paired(args, most):
    """The media paths and their hashes."""
    names, hashes = args.get("media", []), args.get("media_sha256", [])
    if len(names) != len(hashes) or len(names) > most:
        raise NotSent(f"give at most {most} media, each with its sha256")
    if not all(isinstance(name, str) for name in names) or not all(
            isinstance(h, str) and re.fullmatch(r"[0-9a-f]{64}", h) for h in hashes):
        raise NotSent("media are paths and media_sha256 lowercase hex digests")
    return names, hashes


def approved_media(opened, name, sha256, limit):
    """An open file that is the approved one, and its size."""
    file, size = opened.enter_context(media(name))
    if size > limit:
        raise NotSent(f"the media is over {limit} bytes")
    return approved(opened, file, size, sha256), size


def blocks(file, size, sha256, amount):
    """The file in pieces. Raises after the last if it was not the approved one,
    which is before anything that could publish."""
    seen, left = hashlib.sha256(), size
    while left:
        block = file.read(min(amount, left))
        if not block:
            raise NotSent("the media changed during the upload")
        seen.update(block)
        left -= len(block)
        if not left and seen.hexdigest() != sha256:
            raise NotSent("the media changed during the upload")
        yield block


def multipart(values, name, data):
    boundary = "chaperone" + os.urandom(16).hex()
    parts = [f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"\r\n\r\n{value}\r\n'
             .encode() for key, value in values.items()]
    parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"; filename="part"'
                 "\r\nContent-Type: application/octet-stream\r\n\r\n".encode() + data + b"\r\n")
    parts.append(f"--{boundary}--\r\n".encode())
    return f"multipart/form-data; boundary={boundary}", b"".join(parts)


def upload(token, args, file, size):
    """The new video's id."""
    snippet = {"title": args["title"], "description": args["description"],
               "categoryId": args.get("category_id", "27")}
    if "tags" in args:
        snippet["tags"] = args["tags"]
    if "language" in args:
        snippet["defaultLanguage"] = args["language"]
    # The spoken language, which need not be that of the title and description.
    if "audio_language" in args:
        snippet["defaultAudioLanguage"] = args["audio_language"]
    body = json.dumps({"snippet": snippet, "status": {
        "privacyStatus": args["privacy"], "selfDeclaredMadeForKids": args["made_for_kids"],
    }}).encode()
    auth = {"Authorization": f"Bearer {token}"}
    query = "?uploadType=resumable&part=snippet,status&notifySubscribers=false"
    # No video exists until its bytes arrive, so a lost answer here sent nothing.
    try:
        headers, _ = send("POST", UPLOAD + query, dict(auth, **{
            "Content-Type": "application/json; charset=UTF-8",
            "X-Upload-Content-Type": "video/mp4",
            "X-Upload-Content-Length": str(size),
        }), body)
    except urllib.error.HTTPError as error:
        if refusal(error):
            raise Refused(f"http_{error.code}") from None
        raise NotSent(f"YouTube answered HTTP {error.code}") from None
    except (OSError, http.client.HTTPException):
        raise NotSent("cannot reach YouTube") from None
    session = headers.get("Location") or ""
    target = urllib.parse.urlsplit(session)
    if target.scheme != "https" or target.hostname != "www.googleapis.com":
        raise NotSent("YouTube gave no upload address")
    global PUBLISHING
    PUBLISHING = True
    try:
        _, data = send("PUT", session, dict(auth, **{
            "Content-Type": "video/mp4", "Content-Length": str(size),
        }), Checked(file, size, args["video_sha256"]))
        video = json.loads(data)["id"]
    except urllib.error.HTTPError as error:
        if refusal(error):
            raise Refused(f"http_{error.code}") from None
        raise Uncertain(f"YouTube answered HTTP {error.code} to the upload") from None
    except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError):
        raise Uncertain("no usable answer to the upload") from None
    if not isinstance(video, str) or not VIDEO_ID.fullmatch(video):
        raise Uncertain("the upload answer has no video id")
    return video


TEXT = {"type": "string"}
TEXTS = {"type": "array", "items": TEXT}
UPLOAD_FIELDS = {
    "account": TEXT, "idempotency_key": TEXT, "channel_id": TEXT,
    "video": TEXT, "video_sha256": TEXT,
    "title": TEXT, "description": TEXT,
    "privacy": {"type": "string", "enum": ["private", "unlisted", "public"]},
    "made_for_kids": {"type": "boolean"},
    "tags": {"type": "array", "items": TEXT}, "category_id": TEXT, "language": TEXT,
    "audio_language": TEXT,
}
OPTIONAL = ("tags", "category_id", "language", "audio_language")
VIDEO_ID = re.compile(r"[A-Za-z0-9_-]{6,64}")
LANGUAGE = re.compile(r"[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*")
THUMBNAIL_FIELDS = {name: TEXT for name in
                    ("account", "idempotency_key", "channel_id", "video_id", "image",
                     "image_sha256")}
CAPTION_FIELDS = {name: TEXT for name in
                  ("account", "idempotency_key", "channel_id", "video_id", "captions_file",
                   "captions_sha256", "language", "name")}
UPDATE_OPTIONAL = ("title", "description", "privacy", "tags", "audio_language")
UPDATE_REQUIRED = ("account", "idempotency_key", "channel_id", "video_id")
UPDATE_FIELDS = {name: UPLOAD_FIELDS[name] if name in UPLOAD_FIELDS else TEXT
                 for name in (*UPDATE_REQUIRED, *UPDATE_OPTIONAL)}
PLAYLIST_FIELDS = {name: TEXT for name in
                   ("account", "idempotency_key", "channel_id", "video_id", "playlist_id")}


def check_fields(args, fields, optional=()):
    kinds = {"string": str, "boolean": bool, "array": list}
    if (not isinstance(args, dict) or set(args) - set(fields)
            or set(fields) - set(optional) - set(args)):
        raise NotSent("missing or unknown field")
    for name, value in args.items():
        if not isinstance(value, kinds[fields[name]["type"]]):
            raise NotSent(f"{name} has the wrong type")
    for name in ("video_sha256", "image_sha256", "captions_sha256"):
        if name in args and not re.fullmatch(r"[0-9a-f]{64}", args[name]):
            raise NotSent(f"{name} must be 64 lowercase hex digits")
    if "channel_id" in args and not CHANNEL_ID.fullmatch(args["channel_id"]):
        raise NotSent("channel_id is not a channel id")
    if "video_id" in args and not VIDEO_ID.fullmatch(args["video_id"]):
        raise NotSent("video_id is not a video id")
    if not ledger.KEY.fullmatch(args["idempotency_key"]):
        raise NotSent("bad idempotency_key")
    account = os.environ.get("CHAPERONE_SOCIAL_ACCOUNT", "")
    if not re.fullmatch(r"[a-z0-9-]+", account) or args["account"] != account:
        raise NotSent("this server is not set up for that account")


def check(args):
    check_fields(args, UPLOAD_FIELDS, OPTIONAL)
    if not all(isinstance(tag, str) for tag in args.get("tags", [])):
        raise NotSent("tags must be text")
    if args["privacy"] not in UPLOAD_FIELDS["privacy"]["enum"]:
        raise NotSent("unknown privacy")
    if "audio_language" in args and not LANGUAGE.fullmatch(args["audio_language"]):
        raise NotSent("audio_language is not a language tag")
    if not 0 < len(args["title"]) <= 100 or len(args["description"].encode()) > 5000:
        raise NotSent("the title or description is empty or too long")


def whole(name, sha256, limit):
    """A small approved file, read once: what is hashed is what is sent."""
    with media(name) as (file, size):
        if not 0 < size <= limit:
            raise NotSent(f"the file is empty or over {limit} bytes")
        data = file.read(limit + 1)
    if hashlib.sha256(data).hexdigest() != sha256:
        raise NotSent("the file is not the one that was approved")
    return data


def post_small(url, token, content_type, body, method="POST"):
    """One request that changes a video. The answer, or why there is none."""
    global PUBLISHING
    headers = {"Authorization": f"Bearer {token}", "Content-Type": content_type,
               "Content-Length": str(len(body))}
    PUBLISHING = True
    try:
        _, data = send(method, url, headers, body)
        return json.loads(data)
    except urllib.error.HTTPError as error:
        if refusal(error):
            raise Refused(f"http_{error.code}") from None
        raise Uncertain(f"YouTube answered HTTP {error.code}") from None
    except (OSError, http.client.HTTPException, ValueError):
        raise Uncertain("no usable answer from YouTube") from None


def database():
    path = os.environ.get("CHAPERONE_SOCIAL_LEDGER", "")
    if not os.path.isabs(path):
        raise NotSent("CHAPERONE_SOCIAL_LEDGER must be an absolute path")
    return path


def publish(tool, args, local, prepare):
    """Run one publishing call once for its key.

    `local` names the fields that do not say what is published. `prepare` does
    everything that can fail without publishing and returns the call that
    publishes, which gives back the outcome.
    """
    global PUBLISHING
    PUBLISHING = False
    path, key = database(), args["idempotency_key"]
    content = ledger.digest(tool, {k: v for k, v in args.items() if k not in local}, [])
    try:
        with ledger.own(path, key) as post:
            with contextlib.ExitStack() as opened:
                if ledger.status(path, key)["state"] == "not_started":
                    run = prepare(opened)
                held = post.claim(content)
                if held is not None:
                    return held
                try:
                    result = run()
                except NotSent:
                    post.release()
                    raise
                except Refused as error:
                    result = {"state": "failed", "reason": str(error)}
                    post.record(result)
                    return result
                except Uncertain:
                    raise
                except Exception as error:
                    if PUBLISHING:
                        raise
                    # Such as a reply shaped as nothing expects.
                    post.release()
                    raise NotSent(f"failed before publishing: {type(error).__name__}") from None
                try:
                    post.record(result)
                except (OSError, sqlite3.Error):
                    raise Uncertain(f"published as {result['remote_id']} but the ledger "
                                    "was not written") from None
                return result
    except ledger.Busy:
        return {"state": "unknown", "reason": "key_in_use"}


def published(remote_id, video):
    return {"state": "published", "remote_id": remote_id, "url": f"https://youtu.be/{video}"}


def youtube_upload(args):
    check(args)

    def prepare(opened):
        original, size = opened.enter_context(media(args["video"]))
        file = approved(opened, original, size, args["video_sha256"])
        token = channel_token(args)

        def run():
            video = upload(token, args, file, size)
            return published(video, video)

        return run

    return publish("youtube_upload", args, ("idempotency_key", "video"), prepare)


def youtube_thumbnail(args):
    check_fields(args, THUMBNAIL_FIELDS)
    video = args["video_id"]
    kind = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg"}.get(
        PurePosixPath(args["image"]).suffix.lower())
    if not kind:
        raise NotSent("the thumbnail must be a png or jpeg file")

    def prepare(opened):
        image = whole(args["image"], args["image_sha256"], MAX_THUMBNAIL)
        token = channel_token(args)
        url = f"{THUMBNAILS}?{urllib.parse.urlencode({'videoId': video, 'uploadType': 'media'})}"

        def run():
            answer = post_small(url, token, kind, image)
            if not (isinstance(answer, dict)
                    and answer.get("kind") == "youtube#thumbnailSetResponse"
                    and isinstance(answer.get("items"), list) and answer["items"]):
                raise Uncertain("the answer does not confirm the thumbnail")
            return published(video, video)

        return run

    return publish("youtube_thumbnail", args, ("idempotency_key", "image"), prepare)


def youtube_caption(args):
    check_fields(args, CAPTION_FIELDS)
    video = args["video_id"]
    if not LANGUAGE.fullmatch(args["language"]):
        raise NotSent("language is not a language tag")
    if not 0 < len(args["name"]) <= 150:
        raise NotSent("the track name is empty or too long")

    def prepare(opened):
        track = whole(args["captions_file"], args["captions_sha256"], MAX_CAPTIONS)
        token = channel_token(args)
        snippet = json.dumps({"snippet": {
            "videoId": video, "language": args["language"], "name": args["name"],
        }}).encode()
        boundary = "chaperone" + os.urandom(16).hex()
        body = b"".join([
            f"--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n".encode(),
            snippet,
            f"\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n".encode(),
            track,
            f"\r\n--{boundary}--\r\n".encode(),
        ])

        def run():
            query = "?uploadType=multipart&part=snippet"
            answer = post_small(CAPTIONS + query, token,
                                f"multipart/related; boundary={boundary}", body)
            caption = answer.get("id") if isinstance(answer, dict) else None
            if not isinstance(caption, str) or not re.fullmatch(r"[A-Za-z0-9_=-]{6,128}", caption):
                raise Uncertain("the caption answer has no id")
            return published(caption, video)

        return run

    return publish("youtube_caption", args, ("idempotency_key", "captions_file"), prepare)


# What an update keeps. YouTube clears or resets what is left out of a part.
SNIPPET = ("title", "categoryId", "description", "tags", "defaultLanguage",
           "defaultAudioLanguage")
STATUS = ("privacyStatus", "embeddable", "license", "publicStatsViewable",
          "selfDeclaredMadeForKids", "containsSyntheticMedia")


def current(token, video):
    """The video's snippet and status as they are now."""
    query = urllib.parse.urlencode({"part": "snippet,status", "id": video})
    try:
        _, data = send("GET", f"{VIDEOS}?{query}", {"Authorization": f"Bearer {token}"}, None)
        item = json.loads(data)["items"][0]
        return item["snippet"], item["status"]
    except (OSError, http.client.HTTPException, ValueError, KeyError, IndexError, TypeError):
        raise NotSent("cannot read the video") from None


def merged(snippet, status, args):
    """The parts to send: only those with a change, each with all it must keep."""
    parts = {}
    changes = {k: args[k] for k in ("title", "description", "tags") if k in args}
    if changes:
        if not snippet.get("title") or not snippet.get("categoryId"):
            raise NotSent("the video's title or category could not be read")
        kept = {**{k: snippet[k] for k in SNIPPET if k in snippet}, **changes}
        if "audio_language" in args:
            kept["defaultAudioLanguage"] = args["audio_language"]
        # Left out, YouTube sets it to en-US.
        if not kept.get("defaultAudioLanguage"):
            raise NotSent("the video has no audio language; pass audio_language")
        parts["snippet"] = kept
    if "privacy" in args:
        if any(k not in status for k in ("embeddable", "license", "publicStatsViewable")):
            raise NotSent("the video's settings could not be read")
        kept = {k: status[k] for k in STATUS if k in status}
        kept["privacyStatus"] = args["privacy"]
        # A scheduled time belongs to a private video only.
        if args["privacy"] == "private" and "publishAt" in status:
            kept["publishAt"] = status["publishAt"]
        parts["status"] = kept
    return parts


def youtube_update(args):
    check_fields(args, UPDATE_FIELDS, UPDATE_OPTIONAL)
    video = args["video_id"]
    if not any(name in args for name in ("title", "description", "privacy", "tags")):
        raise NotSent("nothing to change")
    if "title" in args and not 0 < len(args["title"]) <= 100:
        raise NotSent("the title is empty or too long")
    if len(args.get("description", "").encode()) > 5000:
        raise NotSent("the description is too long")
    if not all(isinstance(tag, str) for tag in args.get("tags", [])):
        raise NotSent("tags must be text")
    if "privacy" in args and args["privacy"] not in UPLOAD_FIELDS["privacy"]["enum"]:
        raise NotSent("unknown privacy")
    if "audio_language" in args:
        if not LANGUAGE.fullmatch(args["audio_language"]):
            raise NotSent("audio_language is not a language tag")
        if not any(name in args for name in ("title", "description", "tags")):
            raise NotSent("audio_language goes with a change of text")

    def prepare(opened):
        token = channel_token(args)

        def run():
            # Read just before writing: YouTube offers no conditional write, so
            # an edit made between the two is lost.
            parts = merged(*current(token, video), args)
            answer = post_small(f"{VIDEOS}?part={','.join(parts)}", token,
                                "application/json; charset=UTF-8",
                                json.dumps({"id": video, **parts}).encode(), "PUT")
            if not isinstance(answer, dict) or answer.get("id") != video:
                raise Uncertain("the answer does not name the video")
            return published(video, video)

        return run

    return publish("youtube_update", args, ("idempotency_key",), prepare)


def youtube_playlist_add(args):
    check_fields(args, PLAYLIST_FIELDS)
    video = args["video_id"]
    if not re.fullmatch(r"[A-Za-z0-9_-]{10,64}", args["playlist_id"]):
        raise NotSent("playlist_id is not a playlist id")

    def prepare(opened):
        token = channel_token(args)
        body = json.dumps({"snippet": {
            "playlistId": args["playlist_id"],
            "resourceId": {"kind": "youtube#video", "videoId": video},
        }}).encode()

        def run():
            answer = post_small(f"{PLAYLIST_ITEMS}?part=snippet", token,
                                "application/json; charset=UTF-8", body)
            item = answer.get("id") if isinstance(answer, dict) else None
            if not isinstance(item, str) or not re.fullmatch(r"[A-Za-z0-9_=.-]{6,128}", item):
                raise Uncertain("the playlist answer has no id")
            return published(item, video)

        return run

    return publish("youtube_playlist_add", args, ("idempotency_key",), prepare)


def only_key(args):
    if (not isinstance(args, dict) or set(args) != {"idempotency_key"}
            or not isinstance(args["idempotency_key"], str)
            or not ledger.KEY.fullmatch(args["idempotency_key"])):
        raise NotSent("this tool takes idempotency_key")
    return args["idempotency_key"]


def publish_status(args):
    key = only_key(args)
    return ledger.status(database(), key)


def publish_close(args):
    key = only_key(args)
    try:
        with ledger.own(database(), key) as post:
            return post.close()
    except ledger.Busy:
        return {"state": "unknown", "reason": "key_in_use"}


TOOLS = {
    "youtube_upload": (youtube_upload, "Upload a video to YouTube.", UPLOAD_FIELDS,
                       [n for n in UPLOAD_FIELDS if n not in OPTIONAL]),
    "youtube_thumbnail": (youtube_thumbnail, "Set a video's thumbnail.", THUMBNAIL_FIELDS,
                          list(THUMBNAIL_FIELDS)),
    "youtube_caption": (youtube_caption, "Add a caption track to a video.", CAPTION_FIELDS,
                        list(CAPTION_FIELDS)),
    "youtube_update": (youtube_update, "Change a video's text or privacy.", UPDATE_FIELDS,
                       list(UPDATE_REQUIRED)),
    "youtube_playlist_add": (youtube_playlist_add, "Add a video to a playlist.",
                             PLAYLIST_FIELDS, list(PLAYLIST_FIELDS)),
    "publish_status": (publish_status, "What the ledger holds for a key.",
                       {"idempotency_key": TEXT}, ["idempotency_key"]),
    "publish_close": (publish_close, "Give up a key so that it can never publish.",
                      {"idempotency_key": TEXT}, ["idempotency_key"]),
}


for network in (x, linkedin, instagram, bluesky):
    TOOLS.update(network.tools(sys.modules[__name__]))


# The fields of each tool that do not say what is published.
LOCAL = {
    "youtube_upload": ("idempotency_key", "video"),
    "youtube_thumbnail": ("idempotency_key", "image"),
    "youtube_caption": ("idempotency_key", "captions_file"),
    "youtube_update": ("idempotency_key",),
    "youtube_playlist_add": ("idempotency_key",),
}


def earlier(name, args):
    """What is held for a YouTube key from before calls named their channel, or
    for a call that does not name one. Nothing is sent for either."""
    if name not in LOCAL or not isinstance(args, dict):
        return None
    key = args.get("idempotency_key")
    if not isinstance(key, str) or not ledger.KEY.fullmatch(key):
        return None
    path = database()
    held = ledger.content_of(path, key)
    if held is None:
        return None
    old = ledger.digest(name, {k: v for k, v in args.items()
                               if k not in (*LOCAL[name], "channel_id")}, [])
    # A closed key, with no digest, answers whatever the call says.
    if held in ("", old):
        return ledger.status(path, key)
    if "channel_id" not in args:
        return {"state": "unknown", "reason": "key_used_for_other_content"}
    return None


def call(name, args):
    """(outcome, whether it is an error)."""
    if name not in TOOLS:
        return {"state": "not_started", "reason": "unknown tool"}, True
    try:
        result = earlier(name, args) or TOOLS[name][0](args)
    except NotSent as error:
        return {"state": "not_started", "reason": str(error)}, True
    # For the two ledger tools, any state read from the ledger is an answer.
    ledger_tool = name in ("publish_status", "publish_close")
    return result, not ledger_tool and result["state"] != "published"


def respond(message):
    method, params = message.get("method"), message.get("params") or {}
    if "id" not in message:
        return None
    reply = {"jsonrpc": "2.0", "id": message["id"]}
    if method == "initialize":
        reply["result"] = {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "chaperone-pack-social", "version": "0.0.2"},
        }
    elif method == "ping":
        reply["result"] = {}
    elif method == "tools/list":
        reply["result"] = {"tools": [
            {"name": name, "description": description, "inputSchema": {
                "type": "object", "properties": fields, "required": required,
                "additionalProperties": False}}
            for name, (_, description, fields, required) in TOOLS.items()
        ]}
    elif method == "tools/call":
        outcome, failed = call(params.get("name"), params.get("arguments"))
        reply["result"] = {"content": [{"type": "text", "text": json.dumps(outcome)}],
                           "isError": failed}
    else:
        reply["error"] = {"code": -32601, "message": "method not found"}
    return reply


def main():
    for line in sys.stdin:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if not isinstance(message, dict):
            continue
        try:
            reply = respond(message)
        except Exception as error:
            # Ending without a reply is what records `uncertain`. Only the type
            # of an unexpected error is shown: its text could hold a secret.
            why = str(error) if isinstance(error, Uncertain) else type(error).__name__
            print(f"social: {why}; check the network before anything else", file=sys.stderr)
            sys.exit(1)
        if reply is not None:
            print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    main()
