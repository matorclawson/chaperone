"""One record for each idempotency key, so that a repeat cannot publish twice."""

import argparse
from contextlib import closing
import hashlib
import json
import re
import sqlite3

KEY = re.compile(r"[A-Za-z0-9_.:-]{1,128}")


def digest(tool, fields, media):
    """What a key stands for: the tool, its fields and the media's contents."""
    hashes = [hashlib.sha256(data).hexdigest() for data in media]
    return hashlib.sha256(json.dumps([tool, fields, hashes], sort_keys=True).encode()).hexdigest()


def connect(path):
    db = sqlite3.connect(path, timeout=30)
    # The claim must be on disk before anything is sent.
    db.execute("PRAGMA synchronous = FULL")
    db.execute("CREATE TABLE IF NOT EXISTS posts (key TEXT PRIMARY KEY, digest TEXT NOT NULL,"
               " result TEXT)")
    return db


def claim(path, key, content):
    """None if the caller may now send; otherwise the outcome to return instead."""
    if not KEY.fullmatch(key):
        return {"state": "failed", "reason": "bad_idempotency_key"}
    with closing(connect(path)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        row = db.execute("SELECT digest, result FROM posts WHERE key = ?", (key,)).fetchone()
        if row is None:
            db.execute("INSERT INTO posts VALUES (?, ?, NULL)", (key, content))
            return None
    if row[0] != content:
        # Not `failed`: the post this key was first used for may be live.
        return {"state": "unknown", "reason": "key_used_for_other_content"}
    return json.loads(row[1]) if row[1] else {"state": "unknown", "reason": "no_result_recorded"}


def status(path, key):
    """What is held for a key, without claiming it."""
    with closing(connect(path)) as db:
        row = db.execute("SELECT result FROM posts WHERE key = ?", (key,)).fetchone()
    if row is None:
        return {"state": "not_started"}
    return json.loads(row[0]) if row[0] else {"state": "unknown", "reason": "no_result_recorded"}


def record(path, key, result):
    """Keep a definite outcome. An unknown one is left as the claim."""
    if result["state"] not in ("published", "failed"):
        raise ValueError("only published or failed can be recorded")
    with closing(connect(path)) as db, db:
        done = db.execute("UPDATE posts SET result = ? WHERE key = ? AND result IS NULL",
                          (json.dumps(result), key))
        if done.rowcount != 1:
            raise ValueError("no open claim for this key")


def release(path, key):
    """Drop an open claim. Only for a request known never to have left."""
    with closing(connect(path)) as db, db:
        db.execute("DELETE FROM posts WHERE key = ? AND result IS NULL", (key,))


def main(argv=None):
    parser = argparse.ArgumentParser(description="Settle an unknown outcome after checking it.")
    parser.add_argument("--db", required=True)
    parser.add_argument("command", choices=["settle"])
    parser.add_argument("key")
    parser.add_argument("state", choices=["published", "failed"])
    parser.add_argument("--remote-id")
    args = parser.parse_args(argv)
    if args.state == "published" and not args.remote_id:
        parser.error("published needs --remote-id")
    result = {"state": args.state}
    if args.state == "published":
        result["remote_id"] = args.remote_id
    else:
        result["reason"] = "settled_by_operator"
    try:
        record(args.db, args.key, result)
    except (ValueError, sqlite3.Error) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
