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

Tested against a stand-in for the HTTP API, not a running gateway.
