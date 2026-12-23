# Contracts

## `zeocore-v1/` (vendored, unchanged)

Copied from [zeocore](https://github.com/zeroemployeeorg/zeocore) (MIT, see
`zeocore-v1/LICENSE`) at the commit in `SOURCE_COMMIT`. `make contracts`
checks the bytes. Do not edit; a change is a new Chaperone schema.

`wrap-mcp` shows the `approval` card on the terminal. Nothing validates
against these files yet. Two gaps are open:

- `access.receipt-v2` records a citation read (`reader`, `item_ref`,
  `purpose: citation_link`) and forbids extra fields, so it cannot record a
  tool side effect. Chaperone writes `chaperone-v1/side-effect-receipt-v1`.
- The `approval` card in `ui.intervention-card` has no field for risk class,
  idempotency key or a signed challenge token, and forbids extra fields.

## `chaperone-v1/`

Schemas Chaperone owns.

## `chaperone-v2/`

Proposed receipt v2 and approval and result cards. Nothing in the runtime
writes or reads them yet.
