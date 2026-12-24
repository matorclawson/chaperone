"""Publish a verified Chaperone receipt log to a Dostoevsky topic.

Optional: Chaperone never needs it. Standard library only. Each receipt is
published with its own hash as the publish id, so sending a log again adds
nothing while the records are still retained.
"""

import argparse
import http.client
import ipaddress
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from urllib.parse import urlencode, urlsplit

TIMEOUT_SECONDS = 40


class SinkError(Exception):
    pass


def connect(url):
    """A connection that may carry the token: https, or http to this machine."""
    try:
        parts = urlsplit(url)
        host, port = parts.hostname or "", parts.port
    except ValueError:
        raise SinkError("the url is not valid") from None
    # The url is not repeated in errors: it may hold a password.
    if parts.username is not None or parts.password is not None or parts.query or parts.fragment:
        raise SinkError("the url takes a scheme, host, port and path only")
    try:
        local = host == "localhost" or ipaddress.ip_address(host).is_loopback
    except ValueError:
        local = False
    if parts.scheme == "https" and host:
        make = http.client.HTTPSConnection
    elif parts.scheme == "http" and local:
        make = http.client.HTTPConnection
    else:
        raise SinkError("use https, or http to a loopback address: the token grants the whole store")
    prefix = parts.path.rstrip("/") + "/dostoevsky/client/v1/publish?"
    return make(host, port, timeout=TIMEOUT_SECONDS), prefix


def verified_lines(log, binary):
    """The log's lines, taken from a copy that `chaperone receipts verify` passed,
    so that what is sent is what was checked."""
    with tempfile.TemporaryDirectory() as folder:
        copy = os.path.join(folder, "receipts.jsonl")
        shutil.copyfile(log, copy)
        # The verifier has no use for the token.
        environment = {k: v for k, v in os.environ.items() if k != "DOSTOEVSKY_TOKEN"}
        done = subprocess.run(
            [binary, "receipts", "verify", copy], capture_output=True, env=environment
        )
        if done.returncode != 0:
            raise SinkError("the log does not verify: " + done.stderr.decode("utf-8", "replace").strip())
        with open(copy, "rb") as file:
            return [line for line in file.read().split(b"\n") if line]


def ship(log, url, topic, token, binary="chaperone"):
    """Publish every receipt in order and return how many were acknowledged."""
    # Checked here: the HTTP library's own error would print the value.
    if not re.fullmatch(r"[!-~]{1,4096}", token):
        raise SinkError("the token is empty or has characters a header cannot carry")
    lines = verified_lines(log, binary)
    if not lines:
        return 0
    # One key for the log keeps its receipts in one partition, in order.
    key = json.loads(lines[0])["receipt_sha256"]
    connection, prefix = connect(url)
    headers = {"Authorization": "Bearer " + token, "Content-Type": "application/octet-stream"}
    sent = 0
    try:
        for line in lines:
            query = urlencode({"topic": topic, "key": key, "id": json.loads(line)["receipt_sha256"]})
            # Redirects are not followed, so the token goes nowhere else.
            connection.request("POST", prefix + query, body=line, headers=headers)
            response = connection.getresponse()
            response.read(4096)
            if not 200 <= response.status < 300 or response.getheader("Dostoevsky-Offset") is None:
                raise SinkError(f"publish refused with status {response.status} after {sent} receipts")
            response.read()
            sent += 1
    except (OSError, http.client.HTTPException) as error:
        raise SinkError(f"cannot publish after {sent} receipts: {error}") from error
    finally:
        connection.close()
    return sent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log")
    parser.add_argument("--url", default="http://127.0.0.1:8787")
    parser.add_argument("--topic", default="chaperone-receipts")
    parser.add_argument("--chaperone", default=os.environ.get("CHAPERONE_BIN", "chaperone"))
    args = parser.parse_args()
    # From the environment only: arguments are visible to other users.
    token = os.environ.get("DOSTOEVSKY_TOKEN")
    if not token:
        sys.exit("set DOSTOEVSKY_TOKEN")
    try:
        sent = ship(args.log, args.url, args.topic, token, args.chaperone)
    except (SinkError, OSError) as error:
        sys.exit(f"sink failed: {error}")
    print(f"ok: {sent} receipt(s) acknowledged")


if __name__ == "__main__":
    main()
