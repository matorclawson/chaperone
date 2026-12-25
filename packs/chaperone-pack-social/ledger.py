"""One record for each idempotency key, so that a repeat cannot publish twice."""

import argparse
import contextlib
from contextlib import closing
import fcntl
import hashlib
import json
import os
import re
import sqlite3

KEY = re.compile(r"[A-Za-z0-9_.:-]{1,128}")


def digest(tool, fields, media):
    """What a key stands for: the tool, its fields and the media's contents."""
    hashes = [hashlib.sha256(data).hexdigest() for data in media]
    return hashlib.sha256(json.dumps([tool, fields, hashes], sort_keys=True).encode()).hexdigest()


def real(path):
    """The one name of the ledger, so that every way to it takes the same lock."""
    path = os.path.realpath(path)
    # A hard link is a second name that cannot be followed back to the first.
    if os.path.exists(path) and os.stat(path).st_nlink != 1:
        raise ValueError("the ledger has more than one name; hard links are refused")
    return path


def connect(path):
    db = sqlite3.connect(real(path), timeout=30)
    # The claim must be on disk before anything is sent.
    db.execute("PRAGMA synchronous = FULL")
    db.execute("CREATE TABLE IF NOT EXISTS posts (key TEXT PRIMARY KEY, digest TEXT NOT NULL,"
               " result TEXT)")
    return db


class Busy(Exception):
    """Another process is sending or settling this key."""


def status(path, key):
    """What is held for a key, without claiming it."""
    with closing(connect(path)) as db:
        row = db.execute("SELECT result FROM posts WHERE key = ?", (key,)).fetchone()
    if row is None:
        return {"state": "not_started"}
    return json.loads(row[0]) if row[0] else {"state": "unknown", "reason": "no_result_recorded"}


def content_of(path, key):
    """The digest a key was claimed for, or None if nothing is held. A key that
    was closed has an empty one."""
    with closing(connect(path)) as db:
        row = db.execute("SELECT digest FROM posts WHERE key = ?", (key,)).fetchone()
    return row and row[0]


class Post:
    """One key, held by one process. Made by `own`."""

    def __init__(self, path, key):
        self.path, self.key = path, key

    def claim(self, content):
        """None if the caller may now send; otherwise the outcome to return instead."""
        with closing(connect(self.path)) as db, db:
            db.execute("BEGIN IMMEDIATE")
            row = db.execute("SELECT digest, result FROM posts WHERE key = ?",
                             (self.key,)).fetchone()
            if row is None:
                db.execute("INSERT INTO posts VALUES (?, ?, NULL)", (self.key, content))
                return None
        # A closed key has no contents to compare.
        if row[0] and row[0] != content:
            # Not `failed`: the post this key was first used for may be live.
            return {"state": "unknown", "reason": "key_used_for_other_content"}
        return status(self.path, self.key)

    def close(self):
        """Give up a key that was never claimed; otherwise say what is held."""
        closed = json.dumps({"state": "failed", "reason": "closed"})
        with closing(connect(self.path)) as db, db:
            db.execute("INSERT OR IGNORE INTO posts VALUES (?, '', ?)", (self.key, closed))
        return status(self.path, self.key)

    def record(self, result):
        """Keep a definite outcome. An unknown one is left as the claim."""
        if result["state"] not in ("published", "failed"):
            raise ValueError("only published or failed can be recorded")
        with closing(connect(self.path)) as db, db:
            done = db.execute("UPDATE posts SET result = ? WHERE key = ? AND result IS NULL",
                              (json.dumps(result), self.key))
            if done.rowcount != 1:
                raise ValueError("no open claim for this key")

    def release(self):
        """Drop an open claim. Only for a request known never to have left."""
        with closing(connect(self.path)) as db, db:
            db.execute("DELETE FROM posts WHERE key = ? AND result IS NULL", (self.key,))


@contextlib.contextmanager
def own(path, key):
    """Hold a key from before the claim until its outcome is recorded.

    The lock goes when the holder ends, however it ends, so a claim left by a
    process that died can be settled and one still being sent cannot.
    """
    if not KEY.fullmatch(key):
        raise ValueError("bad idempotency key")
    name = hashlib.sha256(key.encode()).hexdigest()
    path = real(path)
    locks = f"{path}.locks"
    os.makedirs(locks, mode=0o700, exist_ok=True)
    # The file stays: removing it would let two processes lock different files.
    with open(os.path.join(locks, name), "a") as file:
        try:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Busy("the key is being sent or settled") from None
        yield Post(path, key)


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
        with own(args.db, args.key) as post:
            post.record(result)
    except (Busy, OSError, ValueError, sqlite3.Error) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
