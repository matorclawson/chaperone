# chaperone-sink-dostoevsky

Copies a Chaperone receipt log into a [Dostoevsky](https://github.com/rodriveracom/dostoevsky)
topic. Optional: Chaperone works without it, and the log stays the record.

```sh
export DOSTOEVSKY_TOKEN=...   # never on the command line
python3 sink.py --url http://127.0.0.1:8787 --topic chaperone-receipts receipts.jsonl
```

- The log is verified first, and what is sent is what was verified.
- Sending it again adds nothing while Dostoevsky still retains the records.
- The token is sent over `https`, or `http` to a loopback address only.
- Receipts hold tool names and hashes, not arguments or output. A hash of a
  guessable input can still be matched by guessing.
- It sends one log when you run it. It does not follow a log as it grows.

The tests use a stand-in for the HTTP API. On 2026-12-29, on macOS, the sink was
also run by hand against the Rust gateway built from Dostoevsky `cd359f5`
(the commit later released as `v0.6.0-alpha.2`), on
loopback with a new journal. The three receipts of
`contracts/chaperone-v1/fixtures/receipts.jsonl` read back byte for byte. Sending
the log again, before and after a gateway restart, added nothing, and a wrong
token was refused with status 401.

A log of 5000 receipts (2.5 MB, all denials) was also sent to the same build, over
`http` and over `https` with a self-signed certificate trusted through
`SSL_CERT_FILE`. Each first send took about 18.5 seconds on an Apple silicon Mac,
and each resend under a second with the journal no larger. The records stored over
`http` read back identical and in order. Without `SSL_CERT_FILE` the certificate
was refused and nothing was sent. Retention was not tried. No `v0.6.0` GA build exists to
try yet.
