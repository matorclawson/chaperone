# Language bindings

Thin wrappers that run the `chaperone` binary. They have no third-party
dependencies and contain no policy, scrubbing or receipt logic of their own.

| Package | Path |
| --- | --- |
| `pychaperone` (Python 3.9+) | `python/` |
| `chaperone.js` (Node 18+) | `js/` |

Both offer `scrub`, `check_policy` / `checkPolicy` and `verify_receipts` /
`verifyReceipts`. The binary is taken from the `binary` argument, then the
`CHAPERONE_BIN` environment variable, then `PATH`. Any failure raises; `scrub`
never hands back the unscrubbed text.

Not here yet: the `harden` decorator (Milestone 2). Neither package is published.
