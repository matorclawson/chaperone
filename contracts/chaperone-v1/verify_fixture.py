"""Independent check of the receipt fixture, written from ENCODING.md."""

import hashlib
import json
import pathlib


def string(s):
    out = []
    for c in s:
        if c in '"\\':
            out.append("\\" + c)
        elif ord(c) < 0x20:
            out.append("\\u%04x" % ord(c))
        else:
            out.append(c)
    return '"' + "".join(out) + '"'


def encode(obj):
    def value(v):
        if v is None:
            return "null"
        return string(v) if isinstance(v, str) else str(v)

    return "{" + ",".join(string(k) + ":" + value(obj[k]) for k in sorted(obj)) + "}"


def main():
    path = pathlib.Path(__file__).with_name("fixtures") / "receipts.jsonl"
    data = path.read_bytes()
    assert data.endswith(b"\n")
    previous = "0" * 64
    for seq, raw in enumerate(data[:-1].split(b"\n")):
        obj = json.loads(raw)
        assert encode(obj).encode() == raw, f"line {seq + 1}: not canonical"
        claimed = obj.pop("receipt_sha256")
        assert hashlib.sha256(encode(obj).encode()).hexdigest() == claimed
        assert (obj["seq"], obj["prev_sha256"]) == (seq, previous)
        previous = claimed
    print("receipt fixture: OK")


if __name__ == "__main__":
    main()
