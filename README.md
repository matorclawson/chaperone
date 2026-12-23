# Chaperone

A fail-closed boundary for agent tool calls: put it under an existing MCP
server, skill or tool without rewriting it.

**Status: Milestone 0.** The library and three small commands exist. Nothing
wraps or intercepts tools yet: `wrap-mcp`, `mcp-to-cli`, `wrap-skill`, the
Python and JS bindings and the approval cards are later milestones.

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
- A receipt chain detects edits inside the log. Detecting a cut-off tail or a
  full rewrite needs the head hash kept somewhere else.
- The receipt writer targets macOS and Linux.

MIT licensed.
