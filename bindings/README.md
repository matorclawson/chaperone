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

`pychaperone` also has `harden`, which puts a function behind the policy gate:

```python
@pychaperone.harden(policy="chaperone.yaml")
def send_email(to, subject, body): ...
```

The policy names it `send_email`. A call that is not allowed raises `Refused`
without running; an exception from the function becomes `ToolError` with its
message redacted. Arguments, defaults included, and return values must be JSON
values, so a tuple comes back as a list. An interrupted call is recorded as a
tool error, though it may have taken effect. Redacting by field name can change a value's type. Async
and generator functions are refused. Approval prompts need a terminal.

Not here yet: `harden` in `chaperone.js`. Neither package is published.
