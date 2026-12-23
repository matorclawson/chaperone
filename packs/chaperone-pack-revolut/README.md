# chaperone-pack-revolut

A read-only Revolut Business connector pack. **Only the fixture contract exists
so far; there is no connector code.** All data here is synthetic.

A consumer (first: OpenDynamics) imports `fixtures/page-1.json` to `page-3.json`
and must end with `fixtures/expected.json`:

1. Each page matches `contracts/zeocore-v1/revolut.transaction-page`.
2. Key transactions by `id`. The one with the later `updated_at` replaces the
   other. The order pages arrive in does not matter, and importing one twice
   changes nothing.
   Compare times as instants: they may carry fractions or offsets, so string
   order is wrong (`10:00:00.500Z` is after `10:00:00Z`). Compare every digit
   of the fraction; many date libraries stop at microseconds.
   When one `updated_at` instant is written in more than one way, keep the
   spelling that sorts first as a string. Every other field, other times
   included, must be the same text to count as the same contents.
   Two records with the same `id` and `updated_at` but different contents (a
   missing field equals a null one) are a **reconciliation error**: report it,
   keep nothing from that import and do not advance the checkpoint.
   `fixtures/conflict-page.json`, imported with the three pages, must do this.
3. `next_to` continues a listing; the next page may repeat rows.
4. Money is a decimal string. Never parse it as a float.
5. `completed_leg_totals` sums `legs[].amount` of completed transactions per
   currency. It is an import check, not an account balance: `fee` is not applied.

`make contracts` checks these files. Card vectors are in
`contracts/chaperone-v1/fixtures/cards/`.
