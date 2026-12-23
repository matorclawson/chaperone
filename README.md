# Chaperone

A fail-closed boundary for agent tool calls: put it under an existing MCP
server, skill or tool without rewriting it.

**Status: Milestone 1 in review.** `wrap-mcp` puts the gate in front of a stdio
MCP server. `mcp-to-cli`, `wrap-skill`, the Python and JS bindings and the web
approval card are later milestones.

```sh
chaperone wrap-mcp --policy chaperone.yaml -- npx some-mcp-server
```

| Crate | Contents |
| --- | --- |
| `chaperone-core` | policy gate, secret scrubber, receipt chain |
| `chaperone-cli` | the `chaperone` binary |
| `chaperone-rs` | Rust SDK facade |

It runs on its own, with no third-party crates and no other service.

```sh
make verify
cargo run -p chaperone-cli -- policy check examples/chaperone.yaml
echo 'password=hunter2' | cargo run -p chaperone-cli -- scrub
```

## Limits

- Policy files use a small YAML subset; anything else is rejected.
- `read-only` depends on the caller knowing a call's effect from a source the
  operator trusts.
- Scrubbing is heuristic. Short, low-entropy or hex-only secrets with no
  telling name are not detected, and some harmless text is redacted.
- The approval prompt needs a terminal the proxy has to itself. A full-screen
  client on the same terminal competes for your keystrokes; with no terminal,
  calls that need approval are denied. Other messages wait while it is asking.
- Sampling, roots and elicitation are not supported: server requests other than
  `ping` are refused.
- Image and audio blocks cannot be scanned, so they are withheld unless you
  pass `--pass-media`. The server's stderr is redacted line by line unless you
  pass `--pass-server-stderr`. A list's `nextCursor` is returned unchanged.
- Only stdio MCP is handled, not HTTP.
- Redacting by field name can change the type of a value (a numeric `tokens`
  field becomes a string).
- The loop breaker forgets its counts when the proxy restarts. It caps repeats;
  it does not return an earlier result for the same key.
- A receipt is synced to disk before and after each allowed call.
  Receipts from different calls can share a sync.
- A receipt chain detects edits inside the log. Detecting a cut-off tail or a
  full rewrite needs the head hash kept somewhere else.
- The receipt writer targets macOS and Linux.

## Receipt throughput

Three macOS arm64/APFS runs of release build `6c2380d` used a local echo tool
and 200 calls per concurrency level. Each run verified both receipts for every
call. The table reports the median across runs. Amortized time is total workload
time divided by completed calls. End-to-end latency includes both receipt
acknowledgments for each call.

| Calls in flight | Durable calls/s | Amortized ms/call | p50 (ms) | p95 (ms) | p99 (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 80.53 | 12.42 | 9.67 | 19.15 | 31.96 |
| 8 | 457.31 | 2.19 | 14.37 | 31.03 | 39.41 |
| 32 | 1,909.01 | 0.52 | 16.36 | 21.81 | 21.89 |
| 64 | 2,710.39 | 0.37 | 20.35 | 25.61 | 25.64 |

MIT licensed.
