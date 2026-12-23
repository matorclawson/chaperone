#!/usr/bin/env python3
"""Measure a local echo tool directly and through a receipt-writing proxy."""

import argparse
from hashlib import sha256
import json
import math
import os
from pathlib import Path
import platform
from queue import Empty, Queue
import re
import statistics
import subprocess
import sys
import tempfile
from threading import Thread
from time import perf_counter_ns


POLICY = """version: 1
limits:
  max_calls: 10000
tools:
  bench_echo:
    mode: allow-write
"""
TIMEOUT = 15


def tool_result(sample):
    return {"content": [{"type": "text", "text": f"sample-{sample}"}], "isError": False}


def body_hash(body):
    # Benchmark bodies contain only ASCII keys and values with no control characters.
    return sha256(json.dumps(body, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def echo_server():
    for line in sys.stdin:
        request = json.loads(line)
        if request["method"] == "notifications/initialized":
            continue
        if request["method"] == "initialize":
            result = {
                "protocolVersion": request["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "chaperone-benchmark", "version": "1"},
            }
        elif request["method"] == "tools/call" and request["params"]["name"] == "bench_echo":
            result = tool_result(request["params"]["arguments"]["sample"])
        else:
            raise ValueError(f"unexpected benchmark request: {request['method']}")
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)


def send(stream, method, params, request_id=None):
    request = {"jsonrpc": "2.0", "method": method, "params": params}
    if request_id is not None:
        request["id"] = request_id
    stream.write(json.dumps(request, separators=(",", ":")) + "\n")
    stream.flush()


def collect(stream, responses):
    for line in stream:
        responses.put((perf_counter_ns(), line))
    responses.put(None)


def receive(responses):
    try:
        item = responses.get(timeout=TIMEOUT)
    except Empty as error:
        raise RuntimeError("timed out waiting for a benchmark response") from error
    if item is None:
        raise RuntimeError("the benchmark process closed stdout before replying")
    arrived, line = item
    return arrived, json.loads(line)


def measure(command, calls, concurrency):
    with tempfile.TemporaryFile(mode="w+t", encoding="utf-8") as stderr:
        with subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr,
            text=True, encoding="utf-8",
        ) as process:
            responses = Queue()
            reader = Thread(target=collect, args=(process.stdout, responses))
            reader.start()
            try:
                send(process.stdin, "initialize", {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "chaperone-benchmark", "version": "1"},
                }, 0)
                _, hello = receive(responses)
                if hello.get("id") != 0 or hello.get("result", {}).get("protocolVersion") != "2024-11-05":
                    raise RuntimeError(f"unexpected initialization response: {hello}")
                send(process.stdin, "notifications/initialized", {})

                pending = {}
                latencies = []
                next_id = 1
                started = perf_counter_ns()
                while len(latencies) < calls:
                    while len(pending) < concurrency and next_id <= calls:
                        pending[next_id] = perf_counter_ns()
                        send(process.stdin, "tools/call", {
                            "name": "bench_echo", "arguments": {"sample": next_id},
                        }, next_id)
                        next_id += 1
                    arrived, reply = receive(responses)
                    request_id = reply.get("id")
                    if request_id not in pending or reply.get("result") != tool_result(request_id):
                        raise RuntimeError(f"unexpected tool response: {reply}")
                    latencies.append((arrived - pending.pop(request_id)) / 1_000_000)
                process.stdin.close()
                if process.wait(timeout=TIMEOUT) != 0:
                    raise RuntimeError(f"benchmark process exited with status {process.returncode}")
            except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
                stderr.seek(0)
                details = stderr.read().strip()
                raise RuntimeError(f"{error}\n{details}" if details else str(error)) from error
            finally:
                if process.poll() is None:
                    process.kill()
                reader.join(timeout=TIMEOUT)

    ordered = sorted(latencies)
    elapsed_ns = arrived - started
    return {
        "p50_ms": round(statistics.median(ordered), 4),
        "p95_ms": round(ordered[math.ceil(len(ordered) * .95) - 1], 4),
        "p99_ms": round(ordered[math.ceil(len(ordered) * .99) - 1], 4),
        "calls_per_second": round(calls * 1_000_000_000 / elapsed_ns, 2),
        "amortized_ms_per_call": round(elapsed_ns / (calls * 1_000_000), 4),
    }


def verify_calls(log, calls):
    remaining = {body_hash({"sample": sample}): sample for sample in range(1, calls + 1)}
    intents = {}
    with log.open(encoding="utf-8") as stream:
        for line in stream:
            record = json.loads(line)
            input_hash = record["input_sha256"]
            sample = remaining.get(input_hash)
            if sample is None or record["tool"] != "bench_echo" or record["policy_decision"] != "allow":
                raise RuntimeError(f"unexpected benchmark receipt at seq {record['seq']}")

            output_hash = record["output_sha256"]
            if record["schema"] == "chaperone.side-effect-receipt/v1":
                intent = output_hash is None
            elif record["schema"] == "chaperone.side-effect-receipt/v2":
                phase = record["phase"], record["outcome"]
                if phase not in {("intent", "authorized"), ("result", "completed")}:
                    raise RuntimeError(f"unexpected receipt phase or outcome for sample {sample}: {phase}")
                intent = phase == ("intent", "authorized")
            else:
                raise RuntimeError(f"unsupported benchmark receipt schema: {record['schema']}")

            if intent:
                if input_hash in intents:
                    raise RuntimeError(f"duplicate intent receipt for sample {sample}")
                intents[input_hash] = record
                continue

            earlier = intents.pop(input_hash, None)
            if earlier is None or output_hash != body_hash(tool_result(sample)):
                raise RuntimeError(f"missing intent or incorrect result receipt for sample {sample}")
            if "attempt_id" in record and (
                record["attempt_id"] != earlier["attempt_id"] or record["intent_seq"] != earlier["seq"]
            ):
                raise RuntimeError(f"result receipt refers to the wrong intent for sample {sample}")
            del remaining[input_hash]

    if remaining:
        raise RuntimeError(f"missing complete receipt pairs for {len(remaining)} benchmark calls")


def verify_log(binary, log, calls):
    verified = subprocess.run(
        [binary, "receipts", "verify", str(log)], capture_output=True,
        text=True, encoding="utf-8", check=True, timeout=TIMEOUT,
    )
    match = re.fullmatch(r"ok: (\d+) receipt\(s\), head ([0-9a-f]{64})\n", verified.stdout)
    if not match or int(match[1]) != 2 * calls:
        raise RuntimeError(f"expected {2 * calls} verified receipts, got {verified.stdout.strip()}")
    verify_calls(log, calls)
    return {"count": int(match[1]), "head": match[2]}


def benchmark():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True, help="path to a chaperone binary")
    parser.add_argument("--revision", help="source revision the binary was built from")
    parser.add_argument("--work-dir", type=Path, required=True, help="existing directory on the tested filesystem")
    parser.add_argument("--filesystem", required=True, help="filesystem label, such as APFS or ext4")
    parser.add_argument("--calls", type=int, default=200, help="calls per case, at most 10000")
    parser.add_argument("--concurrency", type=int, nargs="+", default=[1, 8, 32], help="in-flight windows, up to 64")
    args = parser.parse_args()
    if not 1 <= args.calls <= 10_000 or any(
        not 1 <= width <= min(64, args.calls) for width in args.concurrency
    ):
        parser.error("use 1–10000 calls and windows from 1 to min(calls, 64)")
    binary = str(args.binary.resolve(strict=True))
    echo = [sys.executable, str(Path(__file__).resolve()), "--echo-server"]
    results = []
    with tempfile.TemporaryDirectory(prefix="chaperone-bench-", dir=args.work_dir) as scratch:
        scratch = Path(scratch).resolve()
        policy = scratch / "policy.yaml"
        policy.write_text(POLICY, encoding="utf-8")
        for index, width in enumerate(args.concurrency):
            log = scratch / f"receipts-{index}.jsonl"
            wrapped = [binary, "wrap-mcp", "--policy", str(policy), "--receipts", str(log), "--", *echo]
            direct = measure(echo, args.calls, width)
            proxied = measure(wrapped, args.calls, width)
            results.append({
                "concurrency": width,
                "direct": direct,
                "proxied": proxied,
                "verified_receipts": verify_log(binary, log, args.calls),
            })

    print(json.dumps({
        "platform": platform.platform(),
        "cpu_count": os.cpu_count(),
        "binary": binary,
        "revision": args.revision,
        "filesystem": args.filesystem,
        "calls_per_case": args.calls,
        "results": results,
    }, indent=2))


if __name__ == "__main__":
    if sys.argv[1:] == ["--echo-server"]:
        echo_server()
    else:
        try:
            benchmark()
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            sys.exit(f"benchmark failed: {error}")
