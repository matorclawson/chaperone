# Chaperone M2 design

**Status** — Chaperone-maintainer relayed the architect's December 23 ruling that cards, the Revolut pack and group commit are M2. CHAPERONE-SOW-01 §4 still lists cards and the first packs under M3. The first M2 fixture slice is open. [PR #5](https://github.com/rodriveracom/chaperone/pull/5)

The architect approved subprocess wrappers for M0 and put native PyO3 and N-API bindings in M3. [PR #4](https://github.com/rodriveracom/chaperone/pull/4)

## Approval cards

Publish versioned Chaperone intervention and result contracts alongside the vendored zeocore schemas. The existing zeocore approval card is display-only. `@chaperone/cards` renders validated card data and submits decisions to the runtime. Terminal and loopback web approvals use the same asynchronous runtime state. The web adapter requires local session authentication and origin and CSRF checks on decision requests.

The runtime prepares a bounded action summary and binds the pending approval to the authenticated actor, session, connector/account, tool, normalized arguments, policy revision and expiry. Approve Once consumes the pending approval atomically. Deny and expiry close it. Edit supersedes it and creates a fresh request after argument validation and policy evaluation. A call that cannot present a safe, intelligible summary stays denied.

The architect approved standard crypto crates for signing challenges. Keep the challenge and raw inputs out of logs and result cards. A result card reports the outcome, attempt ID and hash of its durable terminal receipt. If terminal recording fails after dispatch, show a runtime error indicating that the outcome requires reconciliation.

The proposed Chaperone payloads include a synthetic intervention and a result tied to the v2 receipt fixture. [Card contract](../contracts/chaperone-v2/CARDS.md) · [JSON Schema](../contracts/chaperone-v2/approval-cards.schema.json)

## Revolut pack and OpenDynamics

Ship `chaperone-pack-revolut` separately from the core binary. The first slice reads accounts and transaction pages with scoped credentials supplied by the runtime. Preserve decimal money, currency, stable transaction IDs, UTC timestamps and the `next_to` continuation. Treat a non-advancing or oversized page as an explicit error. Verify completeness at timestamp boundaries before advancing the import checkpoint.

The proposed schema pin is zeocore commit `d4a12fa6c881c0a1f4e8a14e3a3c01e90a3b5b65`, under `contracts/zeocore-v1/`.

| Source schema | SHA-256 |
| --- | --- |
| `revolut.account.schema.json` | `b3a0a7bd6b80de7ce9329f4e1ada95caafd21dacd7bb155c3b46176faa2c0cbd` |
| `revolut.transaction-page.schema.json` | `9b1a0268de9ac35a16a5f3d70659aa7e0d0c516d75efbb6aa0548b8ace641ef6` |

Chaperone and OpenDynamics co-own the import check, as recorded in PR #5. Validate fixture imports first, then exercise the same contract in the Revolut sandbox. Cover restart and overlapping pages with transaction-ID deduplication and verify balance and currency fidelity. Keep raw banking data out of approval cards and receipts. Use a synthetic write tool to test approval and result cards independently of the read-only pack. [PR #5](https://github.com/rodriveracom/chaperone/pull/5)

### OpenDynamics import acceptance

PR #5 at `7d1e739` supplies two accounts, three overlapping transaction pages, a conflict page, an expected merge and two synthetic card vectors. The vendored Revolut schemas match the pin above byte for byte. All six permutations of the three valid pages produce the expected transaction projection. All 24 permutations with the conflict page raise a reconciliation error. The card vectors establish schema compatibility. Runtime tests still need to prove approval consumption and receipt binding.

For each account and listing window, persist the transaction updates and the continuation checkpoint atomically. Replay a committed page and verify the same per-currency completed-leg totals. Force a failure before the checkpoint commits, restart from the saved cursor and verify the same result. Compare timestamps as instants. A newer `updated_at` replaces the earlier observation, and an exact duplicate leaves the stored row unchanged. For a shared transaction ID and equal `updated_at` with divergent normalized data, surface a reconciliation error and leave the checkpoint available for retry. The fixture verifier checks every observed version for conflicts, including versions older than the selected update. Verify checkpoint preservation in the OpenDynamics importer when it runs the conflict fixture.

Exercise a full page whose oldest timestamp is shared by multiple transactions. If the provider cursor cannot establish completeness across that boundary, surface the incomplete window and retain the checkpoint. Match the fixture verifier's transaction-ID secondary sort when creation times tie. Keep decimal amounts and currencies exact, and compare completed-leg totals independently from account balances.

[Revolut transaction retrieval](https://developer.revolut.com/docs/guides/manage-accounts/accounts-and-transactions/retrieve-transactions) · [Revolut sandbox setup](https://developer.revolut.com/docs/guides/manage-accounts/get-started/make-your-first-api-request)

## Durable group commit

Introduce `chaperone.side-effect-receipt/v2` with explicit `gate`, `intent` and `result` phases, an attempt ID distinct from the idempotency key, and typed outcomes. Attempts to perform the same action share a retry key and have different attempt IDs. Use one schema version per file and retain verification of existing v1 chains. The canonical encoding, an independent fixture and verifier compatibility ship with the contract.

The draft includes an interleaved fixture with repeated retry keys, a denied confirmation, an uncertain result and an unresolved intent. [Receipt encoding and attempt rules](../contracts/chaperone-v2/ENCODING.md) · [JSON Schema](../contracts/chaperone-v2/side-effect-receipt-v2.schema.json)

One writer owns the ordered chain and admits work through bounded queues. Cap batches by bytes, record count and oldest wait time. A durable intent acknowledgment permits dispatch. A durable result acknowledgment permits returning the result or rendering a result card. One flush may cover intents and results from different calls. The two records for a single call cross separate flush barriers. Prepare the log and persist any new directory entries before acknowledging the first intent.

[Linux fsync semantics](https://man7.org/linux/man-pages/man2/fsync.2.html)

On a write or flush failure, fail the batch and poison the writer. On restart, verify the log before accepting work. An intent with no verified result is uncertain and requires reconciliation. An automatic retry could duplicate the side effect. Exercise partial writes, process exit before and after each durability acknowledgment, dispatch with no response, sync failure and duplicate approval. Check that restart identifies unresolved attempts and that no result is released before its receipt commits.

The architect confirmed that the M2 gate is **<1 ms amortized time per durable call** at a stated concurrency, equivalent to **>1,000 durable calls/s**. Keep the existing M1 **≤10 ms durable p50** as the serial baseline. Each call's response depends on two durability acknowledgments, even when its records share flushes with other calls. Report end-to-end p50/p95/p99 alongside throughput. Record concurrency, batch size, sync timings, OS and filesystem. The end-to-end measure includes queueing and both durability acknowledgments.

### Sync-failure checks on the v1 candidate

On Debian Bookworm arm64 with Rust 1.89, a local test shim returned `EIO` from the selected receipt `fdatasync` call. The same single-call workload passed on PR #7 head `64932e0` and the encoded-budget follow-up `b425ef2`. [PR #7](https://github.com/rodriveracom/chaperone/pull/7)

| Case | Dispatches seen by echo server | Client response | Wrapper exit | Records visible after exit |
| --- | ---: | --- | ---: | ---: |
| Control | 1 | Result | 0 | 2 |
| Intent sync fails | 0 | None | 2 | 1 |
| Result sync fails | 1 | None | 2 | 2 |

Both faults produced an I/O diagnostic. These checks recorded which appends were readable after exit. Durability after power loss and restart reconciliation still require crash tests with the v2 writer.

### Repeatable baseline

Run the harness against a release binary from the candidate commit. Choose a working directory on the filesystem you want to measure and label it in the report.

```sh
python3 benchmarks/wrap_mcp.py --binary /path/to/chaperone --revision CANDIDATE_SHA \
  --work-dir /path/on/test/filesystem --filesystem APFS
```

The default run sends 200 calls each at windows of 1, 8 and 32, both directly to the local echo tool and through the proxy. Each case excludes process startup and initialization from latency and checks every response. After timing ends, the harness verifies the log and requires an ordered intent and result for each sample, with hashes matching the sample arguments and response. For draft v2 logs it also checks the result's attempt ID and intent reference. The report includes client-visible latency percentiles, completed calls per second and amortized milliseconds per call. The amortized metric divides the elapsed time from the start of the workload to the final response by the completed call count. Run it several times on the same host and filesystem to compare candidate commits. The group-commit implementation still needs to report its batch sizes and sync timings.

Three sequential runs against merged M1 release build `83989bbb050c6a00cb1a2ee9db2e5808406447e8` on an Apple M4 Pro (macOS 27.2.1, arm64, APFS) each sent 200 calls per window. All nine proxied cases verified 400 receipts apiece. The table reports the median of the three runs for each metric, with the observed throughput range in parentheses. Latency percentiles were calculated per run.

| In flight | p50 (ms) | p95 (ms) | p99 (ms) | Calls/s | Amortized ms/call |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 7.97 | 14.11 | 17.27 | 107.05 (106.38–121.82) | 9.34 |
| 8 | 64.85 | 70.94 | 74.98 | 121.62 (104.61–123.65) | 8.22 |
| 32 | 258.77 | 269.82 | 271.87 | 123.29 (114.87–123.65) | 8.11 |

Serial p50 ranged from 7.95 to 8.22 ms, within the M1 target on this host. At 32 in flight, the median throughput was 123.29 calls/s. Meeting the M2 gate at that window would require more than eight times that throughput.

### Group-commit review benchmark

Three sequential runs per revision on the same Apple M4 Pro (macOS 27.2.1, arm64, APFS) issued 200 calls per window. The harness verified 400 receipts in every proxied case. Both revisions passed `make verify`, including the forwarded-size regression test added in `7d9524a`. GitHub listed `f2b7fda` as the PR head at measurement time. The follow-up `7d9524a` budgets batches using the size of encoded messages. [PR #7](https://github.com/rodriveracom/chaperone/pull/7)

| Revision | In flight | p50 (ms) | p95 (ms) | p99 (ms) | Calls/s | Amortized ms/call (range) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `f2b7fda` | 1 | 15.99 | 24.97 | 33.25 | 55.93 | 17.879 (14.395–24.119) |
| `f2b7fda` | 8 | 17.98 | 36.53 | 36.81 | 390.99 | 2.558 (2.216–3.655) |
| `f2b7fda` | 32 | 30.34 | 40.35 | 40.38 | 963.86 | 1.038 (0.911–1.634) |
| `f2b7fda` | 64 | 50.80 | 74.37 | 74.37 | 1,165.26 | 0.858 (0.801–1.162) |
| `7d9524a` | 1 | 14.98 | 19.99 | 23.00 | 65.88 | 15.179 (13.975–17.054) |
| `7d9524a` | 8 | 15.96 | 21.91 | 26.84 | 458.25 | 2.182 (1.961–2.184) |
| `7d9524a` | 32 | 28.71 | 38.63 | 38.78 | 1,103.84 | 0.906 (0.885–1.117) |
| `7d9524a` | 64 | 56.67 | 77.31 | 77.33 | 1,180.15 | 0.847 (0.843–1.664) |

Each row gives medians across three runs. The PR head met the throughput gate in one of three runs at 32 in flight and two of three at 64. The follow-up met the gate in two of three runs at each window.

Serial p50 exceeded 10 ms throughout these runs. A fresh serial-only control on merged M1 `83989bb` also exceeded 10 ms in all three runs, with a median p50 of 13.96 ms and a range of 10.02–14.83 ms. The earlier M1 measurements above were faster, so the serial comparison needs a fresh run alongside the next candidate.

### Group-commit benchmark at 1,000 calls per window

After PR #7 advanced to `7d9524a`, three runs matched the original PR workload with `--calls 1000 --concurrency 1 8 32 64` on the same macOS/APFS host. Release builds alternated with the merged M1 `83989bb` serial control (`--calls 1000 --concurrency 1`). The harness verified 2,000 receipts in each proxied case. [PR #7](https://github.com/rodriveracom/chaperone/pull/7)

| Revision | In flight | p50 (ms) | p95 (ms) | p99 (ms) | Calls/s | Amortized ms/call (range) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `7d9524a` | 1 | 14.92 | 28.64 | 34.02 | 59.01 | 16.948 (14.075–22.379) |
| `7d9524a` | 8 | 21.94 | 37.81 | 42.03 | 341.24 | 2.930 (2.345–3.047) |
| `7d9524a` | 32 | 34.85 | 41.75 | 46.07 | 907.31 | 1.102 (0.806–2.640) |
| `7d9524a` | 64 | 62.07 | 82.94 | 96.01 | 1,275.25 | 0.784 (0.655–2.899) |
| `83989bb` | 1 | 21.89 | 27.98 | 33.96 | 46.80 | 21.366 (20.821–21.637) |

Each row gives medians across three runs. At 32 in flight, one of three runs met the throughput gate. At 64, two of three did. All candidate and M1 control runs exceeded the 10 ms serial p50 target. The source of the run-to-run variation remains undetermined.

### Terminal approval check for `chaperone run`

On macOS, PR #12 at `b916607` ran a harmless shell command under a `confirm` policy. A local pseudo-terminal displayed the tool and its argument list. The command's marker file was absent before the answer in both interactive runs. All three cases passed `chaperone receipts verify`. [PR #12](https://github.com/rodriveracom/chaperone/pull/12)

| Operator response | Exit | Executions | Recorded policy decisions |
| --- | ---: | ---: | --- |
| `yes` | 0 | 1 | `require-confirmation`, `allow`, `allow` |
| `no` | 126 | 0 | `require-confirmation`, `deny` |
| No controlling terminal | 126 | 0 | `require-confirmation`, `deny` |

Only the approved command's final receipt carried an output hash. The no-terminal case emitted a denial diagnostic on stderr.

## Delivery order

1. Define the concurrent benchmark workload and select the challenge library. Land the M1 durability and queue fixes.
2. Freeze the v2 receipt contract, approval state transitions and the Revolut contract pins. Develop the writer, card adapters and pack against those interfaces.
3. Run the crash and approval checks with the synthetic tool and run the OpenDynamics fixture and sandbox imports. Publish the serial and concurrent durable benchmark results.
