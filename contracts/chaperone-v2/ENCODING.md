# Proposed receipt v2 contract

This draft is for the group-commit writer and its consumers. The M1 runtime writes v1. A writer chooses one schema version when it creates a log; a verifier handles each version according to its own contract. Switching versions opens a new log and leaves existing files intact.

## Record encoding

Use the same encoding as v1. The file is UTF-8 JSONL with an LF after every record. Keys are ordered by ASCII byte value. There is no whitespace outside strings. Values are strings, non-negative decimal integers without leading zeros, or `null`. Escape quotes, backslashes and U+0000 through U+001F as in v1. Encode those control characters as lowercase `\u00xx`. Write other characters literally without Unicode normalization.

Write timestamps as UTC calendar dates and times, using `YYYY-MM-DDTHH:MM:SSZ` with years `0001` through `9999` and seconds `00` through `59`.

The lowercase `receipt_sha256` covers the encoded record with that field omitted and no trailing LF. The first record has sequence zero and a `prev_sha256` of 64 zeros. Subsequent records increment the sequence by one and link to the preceding record's `receipt_sha256`. The schema checks line shape. The verifier also checks canonical bytes, hashes, links and the attempt rules below.

The attempt ID is a runtime-generated lowercase UUIDv4 made when a call enters the gate. It stays constant across the records of one attempt. A new attempt gets a new ID even if the idempotency key repeats. Retain the v1 calculation for the idempotency key and input hash. Record a completed tool response's hash over the canonical body after the output policy is applied, excluding the transport envelope. Keep raw inputs, outputs and approval challenges out of receipt records.

## Attempt rules

Each attempt keeps its `tool`, `input_sha256` and `idempotency_key` across records. An edit supersedes the old request and creates a fresh normalized action and attempt for review. A verifier can track attempts in log order even when their records are interleaved.

| Phase | Outcome | Consequence |
| --- | --- | --- |
| `gate` | `awaiting-confirmation` | The runtime waits on the bound approval. A later denial or authorized intent may follow. |
| `gate` | `denied`, `dry-run` | Terminal before dispatch. No intent or result may follow. |
| `intent` | `authorized` | May be the first record or follow confirmation. At most one per attempt. Dispatch waits for its durable acknowledgment. |
| `result` | `completed`, `tool-error` | A valid upstream outcome was received. Use the output hash for the body delivered to the caller. A tool error can coexist with a side effect. |
| `result` | `not-dispatched` | The runtime knows the request never escaped its dispatch boundary. |
| `result` | `uncertain` | The runtime lacks a reliable result after dispatch may have begun. |

Every result is terminal and refers to the earlier intent of the same attempt through `intent_seq`. Reject a second terminal record, repeated confirmation, mismatched references and records after a terminal outcome. The runtime may release a terminal result or render its card only after the result record becomes durable. The card carries the attempt ID, terminal outcome and the terminal receipt hash.

An intent without a result is unresolved on restart, even if the runtime might have crashed before dispatch. Keep unresolved and explicitly uncertain attempts available for reconciliation. A disconnect, partial send or receipt-write failure cannot establish that a side effect did not happen. Do not automatically replay those attempts. A gate record awaiting confirmation without a later intent does not authorize dispatch on restart.

## Signed approval

A call approved by a signed statement, not at a terminal, has no `gate` record: its `intent` is the first record of the attempt, and a reader refuses it anywhere else. That record carries all of `approval_id`, `signer_id`, `key_fingerprint_sha256` (as `ssh-keygen -l` prints it), `signed_payload_sha256` (over the statement file's bytes), `verified_at_utc` and `namespace` (`chaperone-approval-v1`). No other record has any of them. Signatures and keys are never recorded.

## Fixture

`fixtures/interleaved.jsonl` represents four attempts. The first and second share an idempotency key and have different attempt IDs. The second completes while the first is pending, then the first is recorded as uncertain. The third is denied after a confirmation prompt. The fourth has a durable intent and no result. Replaying the fixture must retain the fourth as unresolved and report the first as uncertain.

`make contracts` runs the independent fixture check, `verify_fixtures.py`, with the Python standard library. It checks both schemas, the receipt encoding and chain, the attempt transitions and the card links, and that broken copies of the fixtures are rejected.
