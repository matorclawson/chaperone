"""Run the `chaperone` binary. Every failure raises ChaperoneError."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
from typing import NamedTuple, Optional

__all__ = ["ChaperoneError", "Head", "scrub", "check_policy", "verify_receipts"]

_TIMEOUT_SECONDS = 60


class ChaperoneError(RuntimeError):
    pass


class Head(NamedTuple):
    count: int
    sha256: str


def _run(args: list, binary: Optional[str], data: bytes = b"") -> bytes:
    exe = binary or os.environ.get("CHAPERONE_BIN") or shutil.which("chaperone")
    if not exe:
        raise ChaperoneError("the chaperone binary was not found")
    try:
        done = subprocess.run(
            [exe, *args], input=data, capture_output=True, timeout=_TIMEOUT_SECONDS
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise ChaperoneError(f"cannot run chaperone: {error}") from error
    if done.returncode != 0:
        message = done.stderr.decode("utf-8", "replace").strip()
        raise ChaperoneError(message or f"chaperone exited with {done.returncode}")
    return done.stdout


def scrub(text: str, max_bytes: Optional[int] = None, *, binary: Optional[str] = None) -> str:
    """Redact secrets, then limit the result to `max_bytes` of UTF-8."""
    args = ["scrub"] if max_bytes is None else ["scrub", "--max-bytes", str(max_bytes)]
    return _run(args, binary, text.encode("utf-8", "replace")).decode("utf-8")


def check_policy(path: str, *, binary: Optional[str] = None) -> None:
    """Raise unless the policy file loads."""
    _run(["policy", "check", os.fspath(path)], binary)


def verify_receipts(path: str, *, binary: Optional[str] = None) -> Head:
    """Verify a receipt log and return its head."""
    out = _run(["receipts", "verify", os.fspath(path)], binary).decode("utf-8", "replace")
    found = re.fullmatch(r"ok: (\d+) receipt\(s\), head ([0-9a-f]{64})\n", out)
    if not found:
        raise ChaperoneError("unexpected output from chaperone")
    return Head(int(found[1]), found[2])
