"""Run the `chaperone` binary. Every failure raises ChaperoneError."""

from __future__ import annotations

import functools
import inspect
import json
import os
import re
import shutil
import subprocess
import threading
from typing import NamedTuple, Optional

__all__ = [
    "ChaperoneError",
    "Refused",
    "ToolError",
    "Head",
    "harden",
    "scrub",
    "check_policy",
    "verify_receipts",
]

_TIMEOUT_SECONDS = 60


class ChaperoneError(RuntimeError):
    pass


class Refused(ChaperoneError):
    """The function did not run: denied, a dry run, or a repeat over the cap."""


class ToolError(ChaperoneError):
    """The function raised. The message is its own, redacted."""


class Head(NamedTuple):
    count: int
    sha256: str


def _find(binary: Optional[str]) -> str:
    exe = binary or os.environ.get("CHAPERONE_BIN") or shutil.which("chaperone")
    if not exe:
        raise ChaperoneError("the chaperone binary was not found")
    return exe


def _run(args: list, binary: Optional[str], data: bytes = b"") -> bytes:
    exe = _find(binary)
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


def _deeper(value: object, levels: int) -> bool:
    """Whether `value` nests further than the gate reads."""
    if isinstance(value, dict):
        value = list(value.values())
    if not isinstance(value, list):
        return False
    return levels == 0 or any(_deeper(item, levels - 1) for item in value)


def _line(message: dict) -> bytes:
    """One message as the gate reads it. Raises TypeError or ValueError for
    what it could not read, before anything is sent."""
    line = json.dumps(message, allow_nan=False, ensure_ascii=False).encode("utf-8") + b"\n"
    if _deeper(json.loads(line), 60):
        raise ValueError("nested too deeply")
    if len(line) > 16 * 1024 * 1024:
        raise ValueError("more than 16 MiB")
    return line


class _Gate:
    """One `chaperone gate` process. It is shared by every function hardened
    with the same settings, and kept, so that the repeat caps count across
    calls and a receipt log has one writer."""

    def __init__(self, command: list):
        self._command = command
        # Held for one exchange, never while a function runs.
        self._lock = threading.Lock()
        self._process: Optional[subprocess.Popen] = None
        self._calls = 0

    def next_id(self) -> int:
        with self._lock:
            self._calls += 1
            return self._calls

    def exchange(self, call: int, line: bytes) -> dict:
        with self._lock:
            try:
                if self._process is None:
                    # The gate ignores Ctrl-C, which reaches it too, so that
                    # it can still record how an interrupted call ended.
                    self._process = subprocess.Popen(
                        ["/bin/sh", "-c", 'trap "" INT; exec "$@"', "sh", *self._command],
                        stdin=subprocess.PIPE,
                        stdout=subprocess.PIPE,
                    )
                self._process.stdin.write(line)
                self._process.stdin.flush()
                answer = self._process.stdout.readline()
                # A gate that died is not replaced: a new one would have
                # forgotten the calls already made.
                if not answer.endswith(b"\n"):
                    raise ChaperoneError("the chaperone gate stopped; see its message above")
                reply = json.loads(answer)
                if reply.get("id") != call:
                    raise ChaperoneError("the chaperone gate answered another call")
            except BaseException as error:
                # Such as an interrupt: an answer left unread would be taken
                # for the next call's, and could let it run.
                if self._process is not None:
                    self._process.kill()
                    self._process.wait()
                if isinstance(error, OSError):
                    raise ChaperoneError(f"cannot run chaperone: {error}") from error
                raise
        return reply


_gates: dict = {}
_gates_lock = threading.Lock()


def _gate(
    policy: Optional[str], receipts: Optional[str], binary: Optional[str], v2: bool
) -> _Gate:
    command = [_find(binary), "gate"]
    for flag, path in (("--policy", policy), ("--receipts", receipts)):
        if path is not None:
            command += [flag, os.path.abspath(os.fspath(path))]
    if v2:
        command.append("--receipts-v2")
    with _gates_lock:
        return _gates.setdefault((os.getpid(), *command), _Gate(command))


def _failure(call: int, text: str) -> bytes:
    # Whatever the text holds, it must be sendable.
    text = text.encode("utf-8", "replace")[: 1024 * 1024].decode("utf-8", "replace")
    return _line({"jsonrpc": "2.0", "id": call, "error": {"code": -32000, "message": text}})


def _describe(error: BaseException) -> str:
    try:
        return f"{type(error).__name__}: {error}"
    except Exception:
        return f"{type(error).__name__}: (its message could not be read)"


def _said(reply: dict) -> str:
    """The text of a reply that stands in place of the function's value."""
    if "error" in reply:
        return str(reply["error"].get("message", "chaperone: the call failed"))
    content = reply.get("result", {}).get("content", [])
    return "\n".join(str(block.get("text", "")) for block in content)


def harden(
    tool: Optional[str] = None,
    *,
    policy: Optional[str] = None,
    receipts: Optional[str] = None,
    binary: Optional[str] = None,
    receipts_v2: bool = False,
):
    """Put a function behind the policy gate.

    The policy names it by `tool`, by default its own name. Its arguments are
    what is approved and hashed into the receipts, defaults included, so they
    must be JSON values.
    What it returns must be one too, and comes back redacted; a value over the
    output ceiling comes back as truncated text.
    `receipts_v2` writes v2 receipts, which signed approval needs.
    """

    def decorate(function):
        unsupported = (
            inspect.iscoroutinefunction,
            inspect.isgeneratorfunction,
            inspect.isasyncgenfunction,
        )
        if any(check(function) for check in unsupported):
            raise TypeError("harden does not handle async or generator functions")
        name = tool if tool is not None else function.__name__
        signature = inspect.signature(function)

        @functools.wraps(function)
        def hardened(*args, **kwargs):
            given = signature.bind(*args, **kwargs)
            # What the function would fill in itself is part of the call.
            given.apply_defaults()
            arguments = dict(given.arguments)
            gate = _gate(policy, receipts, binary, receipts_v2)
            call = gate.next_id()
            params = {"name": name, "arguments": arguments}
            request = {"jsonrpc": "2.0", "id": call, "method": "tools/call", "params": params}
            try:
                # A copy, so that what runs is what was approved.
                line = _line(request)
                approved = json.loads(line)["params"]["arguments"]
            except (TypeError, ValueError) as error:
                raise ChaperoneError(f"arguments of {name} are not JSON: {error}") from error
            answer = gate.exchange(call, line)
            if answer.get("method") != "tools/call":
                raise Refused(_said(answer))
            raised = False
            try:
                try:
                    bound = signature.bind_partial()
                    bound.arguments.update(approved)
                    value = function(*bound.args, **bound.kwargs)
                    line = _line({"jsonrpc": "2.0", "id": call, "result": {"value": value}})
                except Exception as error:
                    raised = True
                    line = _failure(call, _describe(error))
            except BaseException:
                # Such as an interrupt. Record an end for the authorized call,
                # then let it carry on.
                try:
                    gate.exchange(call, _failure(call, "interrupted; it may have taken effect"))
                except Exception:
                    pass
                raise
            reply = gate.exchange(call, line)
            if raised:
                raise ToolError(_said(reply)) from None
            if "error" in reply:
                raise ChaperoneError(_said(reply))
            result = reply["result"]
            if "value" in result:
                return result["value"]
            if result.get("isError"):
                raise ChaperoneError(_said(reply))
            return _said(reply)

        return hardened

    return decorate
