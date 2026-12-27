"""Stdio MCP server for the DuckTyper media providers. Run it behind wrap-mcp."""

import base64
import contextlib
import hashlib
import http.client
import json
import os
from pathlib import Path, PurePosixPath
import re
import socket
import ssl
import stat
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

TIMEOUT = 120
POLL_SECONDS = 3
POLL_LIMIT = 80
MAX_INPUT = 64 * 1024 * 1024
MAX_RESPONSE = 128 * 1024 * 1024

ELEVENLABS = "https://api.elevenlabs.io/v1"
RIME = "https://users-east.rime.ai/v1/rime-tts"
SPEECHMATICS = "https://asr.api.speechmatics.com/v2/jobs"
RECRAFT = "https://external.api.recraft.ai/v1/images"
RECRAFT_USER = "https://external.api.recraft.ai/v1/users/me"
GEMINI = "https://generativelanguage.googleapis.com/v1beta/interactions"

KEYS = {
    "elevenlabs": "ELEVENLABS_API_KEY",
    "rime": "RIME_API_KEY",
    "speechmatics": "SPEECHMATICS_API_KEY",
    "recraft": "RECRAFT_API_KEY",
    "nanobanana": "GEMINI_API_KEY",
}


class Refused(Exception):
    """The call failed and the outcome is known."""


class Uncertain(Exception):
    """A request may have reached the provider and no answer came back."""


# Set once a provider has accepted a request of the current call.
ACCEPTED = False
# The `character-cost` header of the current call's last answer, if it had one.
CHARACTERS = None


class NoRedirect(urllib.request.HTTPRedirectHandler):
    # urllib would carry the key to wherever a redirect points.
    def redirect_request(self, *args, **kwargs):
        return None


OPENER = urllib.request.build_opener(NoRedirect)


def never_sent(reason):
    return isinstance(reason, (socket.gaierror, ConnectionRefusedError, ssl.SSLCertVerificationError))


def send(method, url, headers=None, body=None):
    """One request. Returns the response body."""
    global ACCEPTED, CHARACTERS
    request = urllib.request.Request(url, data=body, method=method, headers=headers or {})
    host = urllib.parse.urlsplit(url).hostname
    try:
        with OPENER.open(request, timeout=TIMEOUT) as response:
            # A body that ends with the connection cannot be told from a cut one,
            # and a short Content-Length body is returned without an error.
            CHARACTERS = response.headers.get("character-cost")
            framed = response.chunked or response.length is not None
            data = response.read(MAX_RESPONSE + 1)
            complete = framed and (response.chunked or not response.length)
    except urllib.error.HTTPError as error:
        # The provider's text is not passed on: it can repeat the request.
        # A timeout or server error does not say the work was not done.
        if method != "GET" and (error.code == 408 or error.code >= 500):
            raise Uncertain(f"{host} answered HTTP {error.code}") from None
        raise Refused(f"{host} answered HTTP {error.code}") from None
    except urllib.error.URLError as error:
        if method == "GET" or never_sent(error.reason):
            raise Refused(f"cannot reach {host}") from None
        raise Uncertain(f"the request to {host} was cut off") from None
    except (OSError, http.client.HTTPException):
        if method == "GET":
            raise Refused(f"no answer from {host}") from None
        raise Uncertain(f"no answer from {host}") from None
    ACCEPTED = ACCEPTED or method != "GET"
    if len(data) > MAX_RESPONSE:
        raise Refused(f"the response from {host} is too large")
    if not complete:
        if method == "GET":
            raise Refused(f"the answer from {host} was cut off")
        raise Uncertain(f"the answer from {host} was cut off")
    return data


def parsed(data):
    try:
        value = json.loads(data)
    except ValueError:
        raise Refused("the provider's answer is not JSON") from None
    if not isinstance(value, dict):
        raise Refused("the provider's answer is not an object")
    return value


def key(provider):
    value = os.environ.get(KEYS[provider])
    if not value:
        raise Refused(f"{KEYS[provider]} is not set")
    return value


@contextlib.contextmanager
def under_root(name, create=False):
    """The open folder and file name for a path under the media root.

    Each folder is opened from the one above without following links, so a
    change to the tree during a call cannot lead out of the root.
    """
    root = os.environ.get("CHAPERONE_MEDIA_ROOT")
    if not root or not os.path.isabs(root):
        raise Refused("CHAPERONE_MEDIA_ROOT must be an absolute directory")
    path = PurePosixPath(name)
    if path.is_absolute() or not path.parts:
        raise Refused("the path must be relative to the media root")
    if any(part.startswith(".") for part in path.parts):
        raise Refused("hidden files and folders, and `..`, are refused")
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    folder = None
    try:
        try:
            folder = os.open(Path(root).resolve(), flags)
            for part in path.parts[:-1]:
                if create:
                    with contextlib.suppress(FileExistsError):
                        os.mkdir(part, 0o700, dir_fd=folder)
                parent, folder = folder, os.open(part, flags, dir_fd=folder)
                os.close(parent)
        except OSError:
            raise Refused("cannot open the folder; links are refused") from None
        yield folder, path.parts[-1]
    finally:
        if folder is not None:
            os.close(folder)


def read_input(name, suffixes):
    source = PurePosixPath(name)
    if source.suffix.lower() not in suffixes:
        raise Refused(f"the input must be one of {', '.join(suffixes)}")
    with under_root(name) as (folder, leaf):
        try:
            # Not blocking, so that a pipe cannot hold the server.
            flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
            with os.fdopen(os.open(leaf, flags, dir_fd=folder), "rb") as file:
                found = os.fstat(file.fileno())
                if not stat.S_ISREG(found.st_mode):
                    raise Refused("the input is not a file")
                # A second name may belong to a file outside the root.
                if found.st_nlink != 1:
                    raise Refused("the input has more than one name; hard links are refused")
                data = file.read(MAX_INPUT + 1)
        except OSError:
            raise Refused("cannot read the input file; links are refused") from None
    if len(data) > MAX_INPUT:
        raise Refused("the input file is too large")
    return source, data


def digest(data):
    return hashlib.sha256(data).hexdigest()


def multipart(fields, name, filename, data):
    boundary = "chaperone" + os.urandom(16).hex()
    parts = [
        f'--{boundary}\r\nContent-Disposition: form-data; name="{field}"\r\n\r\n{value}\r\n'.encode()
        for field, value in fields.items()
    ]
    safe = re.sub(r"[^A-Za-z0-9._-]", "_", filename)
    parts.append(
        f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"; filename="{safe}"\r\n'
        "Content-Type: application/octet-stream\r\n\r\n".encode() + data + b"\r\n"
    )
    parts.append(f"--{boundary}--\r\n".encode())
    return {"Content-Type": f"multipart/form-data; boundary={boundary}"}, b"".join(parts)


def post_json(url, headers, payload):
    headers = dict(headers, **{"Content-Type": "application/json"})
    return send("POST", url, headers, json.dumps(payload).encode())


def bearer(provider):
    return {"Authorization": f"Bearer {key(provider)}"}


def number(value):
    """A number that can be passed on. NaN and infinity fail the comparison, and
    so does a huge integer, without being converted to a float."""
    return (isinstance(value, (int, float)) and not isinstance(value, bool)
            and -1e15 <= value <= 1e15)


def cost(unit, amount, **parts):
    """What the provider says a call used. Nothing said is left out, never zero."""
    def counted(value):
        return number(value) and value >= 0

    if not counted(amount):
        return {}
    said = {name: value for name, value in parts.items() if counted(value)}
    return {"cost": dict(unit=unit, amount=amount, basis="reported", **said)}


def characters():
    said = CHARACTERS if isinstance(CHARACTERS, str) else ""
    return cost("elevenlabs_character_cost",
                int(said) if re.fullmatch(r"[0-9]{1,12}", said) else None)


def elevenlabs_tts(args):
    voice = args["voice_id"]
    if not re.fullmatch(r"[A-Za-z0-9]+", voice):
        raise Refused("voice_id must be letters and digits")
    payload = {"text": args["text"], "model_id": args.get("model_id", "eleven_v3"),
               # The settings dt-animationstudio's adapter sends.
               "voice_settings": {"stability": 0.5, "similarity_boost": 0.75,
                                  "style": 0.0, "use_speaker_boost": True}}
    payload.update({name: args[name] for name in ("previous_text", "next_text") if name in args})
    headers = {"xi-api-key": key("elevenlabs"), "Accept": "audio/mpeg"}
    audio = post_json(f"{ELEVENLABS}/text-to-speech/{voice}", headers, payload)
    return audio, characters()


def elevenlabs_sound(args):
    payload = {"text": args["text"]}
    for name in ("duration_seconds", "prompt_influence", "model_id"):
        if name in args:
            payload[name] = args[name]
    url = f"{ELEVENLABS}/sound-generation"
    if "output_format" in args:
        # A query parameter; in the body it is ignored.
        url += "?" + urllib.parse.urlencode({"output_format": args["output_format"]})
    audio = post_json(url, {"xi-api-key": key("elevenlabs")}, payload)
    return audio, characters()


def rime_tts(args):
    payload = {"text": args["text"], "speaker": args["speaker"], "modelId": args["model_id"]}
    speed = args.get("speed_alpha", 1.0)
    if speed <= 0:
        raise Refused("speed_alpha must be above zero")
    if args["model_id"] == "coda":
        # coda ignores speedAlpha, and its own factor runs the other way.
        payload["timeScaleFactor"] = 1 / speed
    else:
        payload.update(speedAlpha=speed, pauseBetweenBrackets=True, phonemizeBetweenBrackets=True)
    return post_json(RIME, dict(bearer("rime"), Accept="audio/mp3"), payload), {}


def speechmatics_align(args):
    source, audio = read_input(args["audio"], (".mp3", ".wav", ".m4a", ".flac", ".ogg"))
    auth = bearer("speechmatics")
    config = {
        "type": "transcription",
        "transcription_config": {
            "language": args.get("language", "en"),
            "operating_point": "enhanced",
            "enable_entities": True,
        },
    }
    headers, body = multipart({"config": json.dumps(config)}, "data_file", source.name, audio)
    job = parsed(send("POST", SPEECHMATICS, dict(headers, **auth), body)).get("id")
    if not isinstance(job, str) or not re.fullmatch(r"[A-Za-z0-9_-]+", job):
        raise Refused("Speechmatics returned no job id")
    try:
        for _ in range(POLL_LIMIT):
            state = parsed(send("GET", f"{SPEECHMATICS}/{job}", auth)).get("job", {}).get("status")
            if state == "done":
                transcript = send("GET", f"{SPEECHMATICS}/{job}/transcript?format=json-v2", auth)
                return transcript, {"job_id": job, "input_sha256": digest(audio)}
            if state != "running":
                raise Refused("the job did not finish")
            time.sleep(POLL_SECONDS)
        raise Refused("the job is still running")
    except Refused as error:
        raise Refused(f"{error} (Speechmatics job {job} was created)") from None


def recraft_url(body):
    image = body.get("image") or (body.get("data") or [{}])[0]
    url = image.get("url", "")
    target = urllib.parse.urlsplit(url)
    if target.scheme != "https" or not (target.hostname or "").endswith(".recraft.ai"):
        raise Refused("Recraft returned no image link on recraft.ai")
    return url


def recraft(endpoint, fields, field, args):
    source, image = read_input(args["image"], (".png", ".jpg", ".jpeg", ".webp"))
    headers, body = multipart(dict(fields, response_format="url"), field, source.name, image)
    answer = parsed(send("POST", f"{RECRAFT}/{endpoint}", dict(headers, **bearer("recraft")), body))
    # Here `credits` is the API units this request was charged.
    extra = dict(cost("recraft_api_unit", answer.get("credits")), input_sha256=digest(image))
    return send("GET", recraft_url(answer)), extra


def recraft_image_to_image(args):
    strength = args["strength"]
    if not 0 <= strength <= 1:
        raise Refused("strength must be from 0 to 1")
    fields = {"prompt": args["prompt"], "strength": strength, "model": "recraftv3", "n": 1}
    for name in ("negative_prompt", "style", "random_seed"):
        if name in args:
            fields[name] = args[name]
    return recraft("imageToImage", fields, "image", args)


def recraft_vectorize(args):
    return recraft("vectorize", {}, "file", args)


def recraft_remove_background(args):
    return recraft("removeBackground", {}, "file", args)


def recraft_balance(args):
    credits = parsed(send("GET", RECRAFT_USER, bearer("recraft"))).get("credits")
    if not number(credits):
        raise Refused("Recraft did not say the balance")
    # Only the number: the account record also names its owner.
    # A balance, not a cost, so the result does not call it `credits`.
    return json.dumps({"credits": credits}).encode(), {"balance_units": credits}


def generated(answer):
    """The first image the model put out. Other steps can carry the input."""
    for step in answer.get("steps") or []:
        if isinstance(step, dict) and step.get("type") == "model_output":
            for block in step.get("content") or []:
                if (isinstance(block, dict) and block.get("type") == "image"
                        and isinstance(block.get("data"), str)
                        and str(block.get("mime_type")).startswith("image/")):
                    return block["data"], block["mime_type"]
    return None


def nanobanana_image(args):
    model = args.get("model", "gemini-3.1-flash-image")
    if not re.fullmatch(r"gemini-[a-z0-9.-]*image[a-z0-9.-]*", model):
        raise Refused("model must be a Gemini image model")
    parts = [{"type": "text", "text": args["prompt"]}]
    extra = {}
    if "image" in args:
        source, image = read_input(args["image"], (".png", ".jpg", ".jpeg", ".webp"))
        kind = {".jpg": "jpeg", ".jpeg": "jpeg"}.get(source.suffix.lower(), source.suffix.lower()[1:])
        data = base64.b64encode(image).decode()
        parts.append({"type": "image", "mime_type": f"image/{kind}", "data": data})
        extra["input_sha256"] = digest(image)
    wanted = {"type": "image", "mime_type": "image/jpeg"}
    wanted.update({name: args[name] for name in ("aspect_ratio", "image_size") if name in args})
    answer = parsed(post_json(
        GEMINI, {"x-goog-api-key": key("nanobanana")},
        # Without `store`, the prompt and images are kept by the provider.
        {"model": model, "input": parts, "response_format": wanted, "store": False},
    ))
    found = generated(answer)
    if not found:
        raise Refused("Gemini returned no image")
    usage = answer.get("usage")
    if isinstance(usage, dict):
        # No key may end in `tokens`: Chaperone redacts its number as a secret.
        extra.update(cost("gemini_token", usage.get("total_tokens"),
                          input=usage.get("total_input_tokens"),
                          output=usage.get("total_output_tokens"),
                          thought=usage.get("total_thought_tokens")))
    return base64.b64decode(found[0]), dict(extra, mime_type=found[1])


TEXT = {"type": "string"}
NUMBER = {"type": "number"}
TOOLS = {
    # name: (handler, description, required, optional)
    "elevenlabs_tts": (elevenlabs_tts, "Speak text with ElevenLabs into an mp3.",
                       {"voice_id": TEXT, "text": TEXT},
                       {"model_id": TEXT, "previous_text": TEXT, "next_text": TEXT}),
    "elevenlabs_sound": (elevenlabs_sound, "Generate a sound effect with ElevenLabs.",
                         {"text": TEXT}, {"duration_seconds": NUMBER, "prompt_influence": NUMBER,
                                          "model_id": TEXT, "output_format": TEXT}),
    "rime_tts": (rime_tts, "Speak text with Rime into an mp3.",
                 {"speaker": TEXT, "model_id": TEXT, "text": TEXT}, {"speed_alpha": NUMBER}),
    "speechmatics_align": (speechmatics_align, "Upload audio; save word timings as json-v2.",
                           {"audio": TEXT}, {"language": TEXT}),
    "recraft_image_to_image": (recraft_image_to_image, "Redraw an image with Recraft.",
                               {"image": TEXT, "prompt": TEXT, "strength": NUMBER},
                               {"negative_prompt": TEXT, "style": TEXT, "random_seed": NUMBER}),
    "recraft_vectorize": (recraft_vectorize, "Vectorize an image with Recraft.", {"image": TEXT}, {}),
    "recraft_remove_background": (recraft_remove_background, "Remove a background with Recraft.",
                                  {"image": TEXT}, {}),
    "recraft_balance": (recraft_balance, "Save the Recraft account's credit balance.", {}, {}),
    "nanobanana_image": (nanobanana_image, "Generate or edit an image with Gemini, as jpeg.",
                         {"prompt": TEXT}, {"image": TEXT, "model": TEXT, "aspect_ratio": TEXT,
                                            "image_size": TEXT}),
}


def schemas():
    return [
        {
            "name": name,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": {**required, **optional, "out": TEXT},
                "required": [*required, "out"],
                "additionalProperties": False,
            },
        }
        for name, (_, description, required, optional) in TOOLS.items()
    ]


def check(args, required, optional):
    kinds = {**required, **optional, "out": TEXT}
    if not isinstance(args, dict) or set(args) - set(kinds) or {*required, "out"} - set(args):
        raise Refused("missing or unknown argument")
    for name, value in args.items():
        wanted = str if kinds[name] is TEXT else (int, float)
        if not isinstance(value, wanted) or isinstance(value, bool):
            raise Refused(f"{name} has the wrong type")


def call(name, args):
    global ACCEPTED, CHARACTERS
    ACCEPTED, CHARACTERS = False, None
    try:
        return produce(name, args)
    except Uncertain:
        raise
    except Exception as error:
        if not ACCEPTED:
            raise
        # The provider may have done and charged for the work, whatever failed
        # afterwards: a bad answer, a download, the write to disk.
        why = str(error) if isinstance(error, Refused) else type(error).__name__
        raise Uncertain(f"{why}, after the provider accepted the request") from None


def produce(name, args):
    if name not in TOOLS:
        raise Refused("unknown tool")
    handler, _, required, optional = TOOLS[name]
    check(args, required, optional)
    with under_root(args["out"], create=True) as (folder, leaf):
        # Claim the file before paying for its contents; nothing is overwritten.
        try:
            flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
            out = os.fdopen(os.open(leaf, flags, 0o600, dir_fd=folder), "wb")
        except OSError:
            raise Refused("cannot create the output file; it must not exist yet") from None
        done = False
        try:
            with out:
                data, extra = handler(args)
                if not data:
                    raise Refused("the provider returned nothing")
                out.write(data)
            done = True
        finally:
            if not done:
                # A failed cleanup must not replace how the call failed.
                try:
                    os.unlink(leaf, dir_fd=folder)
                except OSError:
                    print("studio-media: could not remove the unfinished output", file=sys.stderr)
    # No path: Chaperone redacts a long one as a secret, and the caller has `out`.
    return dict({"bytes": len(data), "sha256": digest(data)}, **extra)


def respond(message):
    """The reply to one message, or None for a notification."""
    method, params = message.get("method"), message.get("params") or {}
    if "id" not in message:
        return None
    reply = {"jsonrpc": "2.0", "id": message["id"]}
    if method == "initialize":
        reply["result"] = {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "chaperone-pack-studio-media", "version": "0.0.2"},
        }
    elif method == "ping":
        reply["result"] = {}
    elif method == "tools/list":
        reply["result"] = {"tools": schemas()}
    elif method == "tools/call":
        try:
            text, failed = json.dumps(call(params.get("name"), params.get("arguments"))), False
        except Refused as error:
            text, failed = str(error), True
        except Uncertain:
            raise
        except Exception as error:
            # Only the type: a message could hold a key or the provider's text.
            text, failed = f"failed: {type(error).__name__}", True
        reply["result"] = {"content": [{"type": "text", "text": text}], "isError": failed}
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
        except Uncertain as error:
            # Ending without a reply is what makes Chaperone record `uncertain`;
            # an error reply would be recorded as a known outcome.
            print(f"studio-media: {error}; the call may have taken effect", file=sys.stderr)
            sys.exit(1)
        if reply is not None:
            print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    main()
