"""Stdio MCP server that publishes, to run behind wrap-mcp. So far: YouTube uploads.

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
import urllib.error
import urllib.parse
import urllib.request

import ledger

TOKEN = "https://oauth2.googleapis.com/token"
UPLOAD = "https://www.googleapis.com/upload/youtube/v3/videos"
SECURITY = "/usr/bin/security"
TIMEOUT = 300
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

    def __init__(self, file, size, sha256):
        self.file, self.left, self.sha256 = file, size, sha256
        self.hash = hashlib.sha256()

    def read(self, amount=65536):
        if not self.left:
            return b""
        block = self.file.read(min(amount if amount > 0 else self.left, self.left))
        self.hash.update(block)
        self.left -= len(block)
        if not block or (not self.left and self.hash.hexdigest() != self.sha256):
            raise Uncertain("the video changed during the upload")
        return block


def approved(file, size, sha256):
    """Refuses, before anything is sent, a file other than the approved one."""
    if not size:
        raise NotSent("the video is empty")
    found = hashlib.sha256()
    while block := file.read(1024 * 1024):
        found.update(block)
    if found.hexdigest() != sha256:
        raise NotSent("the video is not the one that was approved")
    file.seek(0)


def upload(token, args, file, size):
    """The new video's id."""
    snippet = {"title": args["title"], "description": args["description"],
               "categoryId": args.get("category_id", "27")}
    if "tags" in args:
        snippet["tags"] = args["tags"]
    if "language" in args:
        snippet["defaultLanguage"] = args["language"]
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
    if not isinstance(video, str) or not re.fullmatch(r"[A-Za-z0-9_-]{6,64}", video):
        raise Uncertain("the upload answer has no video id")
    return video


TEXT = {"type": "string"}
UPLOAD_FIELDS = {
    "account": TEXT, "idempotency_key": TEXT, "video": TEXT, "video_sha256": TEXT,
    "title": TEXT, "description": TEXT,
    "privacy": {"type": "string", "enum": ["private", "unlisted", "public"]},
    "made_for_kids": {"type": "boolean"},
    "tags": {"type": "array", "items": TEXT}, "category_id": TEXT, "language": TEXT,
}
OPTIONAL = ("tags", "category_id", "language")


def check(args):
    kinds = {"string": str, "boolean": bool, "array": list}
    if (not isinstance(args, dict) or set(args) - set(UPLOAD_FIELDS)
            or set(UPLOAD_FIELDS) - set(OPTIONAL) - set(args)):
        raise NotSent("missing or unknown field")
    for name, value in args.items():
        if not isinstance(value, kinds[UPLOAD_FIELDS[name]["type"]]):
            raise NotSent(f"{name} has the wrong type")
    if not all(isinstance(tag, str) for tag in args.get("tags", [])):
        raise NotSent("tags must be text")
    if args["privacy"] not in UPLOAD_FIELDS["privacy"]["enum"]:
        raise NotSent("unknown privacy")
    if not 0 < len(args["title"]) <= 100 or len(args["description"].encode()) > 5000:
        raise NotSent("the title or description is empty or too long")
    if not re.fullmatch(r"[0-9a-f]{64}", args["video_sha256"]):
        raise NotSent("video_sha256 must be 64 lowercase hex digits")
    if not ledger.KEY.fullmatch(args["idempotency_key"]):
        raise NotSent("bad idempotency_key")
    account = os.environ.get("CHAPERONE_SOCIAL_ACCOUNT", "")
    if not re.fullmatch(r"[a-z0-9-]+", account) or args["account"] != account:
        raise NotSent("this server is not set up for that account")


def database():
    path = os.environ.get("CHAPERONE_SOCIAL_LEDGER", "")
    if not os.path.isabs(path):
        raise NotSent("CHAPERONE_SOCIAL_LEDGER must be an absolute path")
    return path


def youtube_upload(args):
    check(args)
    path, key = database(), args["idempotency_key"]
    content = ledger.digest("youtube_upload",
                            {k: v for k, v in args.items() if k not in ("idempotency_key", "video")},
                            [])
    try:
        with ledger.own(path, key) as post:
            held = ledger.status(path, key)
            with contextlib.ExitStack() as opened:
                if held["state"] == "not_started":
                    # Everything that can fail without publishing comes first.
                    file, size = opened.enter_context(media(args["video"]))
                    approved(file, size, args["video_sha256"])
                    token = access_token(args["account"])
                held = post.claim(content)
                if held is not None:
                    return held
                try:
                    video = upload(token, args, file, size)
                except NotSent:
                    post.release()
                    raise
                except Refused as error:
                    result = {"state": "failed", "reason": str(error)}
                    post.record(result)
                    return result
                result = {"state": "published", "remote_id": video,
                          "url": f"https://youtu.be/{video}"}
                try:
                    post.record(result)
                except (OSError, sqlite3.Error):
                    raise Uncertain(f"published as {video} but the ledger was not written") from None
                return result
    except ledger.Busy:
        return {"state": "unknown", "reason": "key_in_use"}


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
    "publish_status": (publish_status, "What the ledger holds for a key.",
                       {"idempotency_key": TEXT}, ["idempotency_key"]),
    "publish_close": (publish_close, "Give up a key so that it can never publish.",
                      {"idempotency_key": TEXT}, ["idempotency_key"]),
}


def call(name, args):
    """(outcome, whether it is an error)."""
    if name not in TOOLS:
        return {"state": "not_started", "reason": "unknown tool"}, True
    try:
        result = TOOLS[name][0](args)
    except NotSent as error:
        return {"state": "not_started", "reason": str(error)}, True
    # For the other two, any state read from the ledger is an answer.
    return result, name == "youtube_upload" and result["state"] != "published"


def respond(message):
    method, params = message.get("method"), message.get("params") or {}
    if "id" not in message:
        return None
    reply = {"jsonrpc": "2.0", "id": message["id"]}
    if method == "initialize":
        reply["result"] = {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "chaperone-pack-social", "version": "0.0.1"},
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
