# Receipt encoding, `chaperone.side-effect-receipt/v1`

A log is UTF-8. Each receipt is one line ending in a single `\n` (0x0A),
including the last. There is no byte order mark and there are no blank lines.

A line is one JSON object with exactly the members in the schema:

- Members are ordered by the bytes of their names (all names are ASCII).
- No whitespace anywhere outside strings.
- Values are strings, `null` or non-negative integers. Integers are plain
  decimal with no sign, leading zero, fraction or exponent.
- In strings, `"` is written `\"` and `\` is written `\\`. Every character from
  U+0000 to U+001F is written `\u00xx` with lower-case hex, including newline
  and tab (never `\n` or `\t`).
- Every other character is written literally as UTF-8. That includes `/`,
  U+007F, U+2028, U+2029 and all non-ASCII. No Unicode normalization is applied.

`receipt_sha256` is the lower-case hex SHA-256 of the line's object **without**
the `receipt_sha256` member, encoded by the same rules, without the `\n`.
`prev_sha256` is the previous line's `receipt_sha256`, or 64 zeros first.
`seq` counts from 0.

`idempotency_key` is SHA-256 over the tool name's UTF-8 byte length as 8
big-endian bytes, then the tool name, then the input bytes.

`tool` is 1 to 256 Unicode code points (not bytes).

`fixtures/receipts.jsonl` is a valid log. `verify_fixture.py` checks it without
using any Chaperone code.
