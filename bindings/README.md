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

The repeat and rate caps count across runs of your program, in a file under
`HOME` for each policy file. The policy names it `send_email`. A call that is not allowed raises `Refused`
without running; an exception from the function becomes `ToolError` with its
message redacted. `receipts_v2=True` (`receiptsV2: true` in JavaScript) writes v2 receipts, which
signed approval needs; its hash is over the arguments by name in Python and over
`{"args":[...]}` in JavaScript, and the refusal prints it.
Arguments, defaults included, and return values must be JSON
values, so a tuple comes back as a list. An interrupted call is recorded as a
tool error, though it may have taken effect. Redacting by field name can change a value's type. Async
and generator functions are refused. Approval prompts need a terminal.

`chaperone.js` has it too. The wrapper is always async:

```js
const sendEmail = harden(async function send_email(to, subject, body) {},
  { policy: "chaperone.yaml" });
await sendEmail("a@example.com", "hi", "text");
```

What is approved is the list of arguments passed. A default that the function
fills in itself is **not** part of it, so pass every value that matters. `this`
is not part of it either. Arguments must be plain JSON values (no `undefined`,
`Date` or class instances); in a return value, `undefined` properties are left
out and returning nothing gives `null`. Generator functions are refused.
The TypeScript result type is `JsonValue`, not the function's own, because
redaction can change the type of any part.

Neither package is published.
