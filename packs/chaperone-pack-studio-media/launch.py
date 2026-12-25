"""Start the server with its keys taken from the environment or the macOS Keychain.

    python3 launch.py [provider ...]

A key already set, as `openpassword secret exec` sets it, is kept. Each other
key of the named providers (all of them by default) is read from the Keychain
item whose service is its variable name prefixed with `ducktyper.`. No file is
read for a key.
"""

import os
from pathlib import Path
import subprocess
import sys

from server import KEYS

SECURITY = "/usr/bin/security"


def environment(providers, current, security=SECURITY):
    unknown = [name for name in providers if name not in KEYS]
    if unknown:
        raise SystemExit(f"studio-media: unknown provider {unknown[0]}")
    wanted = {KEYS[name] for name in providers or KEYS}
    # A provider that was not asked for gets no key.
    env = {name: value for name, value in current.items()
           if name not in KEYS.values() or name in wanted}
    for variable in sorted(wanted):
        if env.get(variable):
            continue
        found = subprocess.run(
            [security, "find-generic-password", "-s", f"ducktyper.{variable}", "-w"],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, check=False,
        )
        value = found.stdout.rstrip("\n")
        if found.returncode or not value:
            raise SystemExit(f"studio-media: no Keychain item ducktyper.{variable}")
        env[variable] = value
    return env


def main():
    env = environment(sys.argv[1:], dict(os.environ))
    server = str(Path(__file__).resolve().with_name("server.py"))
    os.execve(sys.executable, [sys.executable, "-B", server], env)


if __name__ == "__main__":
    main()
