# Chaperone

A fail-closed boundary for agent tool calls: put it under an existing MCP
server, skill or tool without rewriting it.

**Status: Milestone 1 in review.** `wrap-mcp` puts the gate in front of a stdio
MCP server. `mcp-to-cli`, `wrap-skill`, the Python and JS bindings and the web
approval card are later milestones.

```sh
chaperone wrap-mcp --policy chaperone.yaml -- npx some-mcp-server
```

`run` puts the same gate in front of one command, such as a skill's script.
The policy names it by `--tool`; the command line is what is approved and
hashed into the receipts. Its output is redacted and capped.

```sh
chaperone run --tool send_report --policy chaperone.yaml -- ./scripts/send.sh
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
- `run` gives the command no stdin, reads its output as UTF-8 and prints it
  after it ends. On timeout it kills the command itself; processes the command
  started may keep running. It has no memory ceiling.
- Redacting by field name can change the type of a value (a numeric `tokens`
  field becomes a string).
- The loop breaker forgets its counts when the proxy restarts. It caps repeats;
  it does not return an earlier result for the same key.
- A receipt is synced to disk before and after each allowed call.
- A receipt chain detects edits inside the log. Detecting a cut-off tail or a
  full rewrite needs the head hash kept somewhere else.
- The receipt writer targets macOS and Linux.

MIT licensed.
