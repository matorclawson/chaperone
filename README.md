# Chaperone

A fail-closed boundary for agent tool calls: put it under an existing MCP
server, skill or tool without rewriting it.

**Status: early (`v0.0.3`).** What it does and what has not been shown are in
[CHANGELOG.md](CHANGELOG.md).

```sh
chaperone wrap-mcp --policy chaperone.yaml -- npx some-mcp-server
```

`run` puts the same gate in front of one command, such as a skill's script.
The policy names it by `--tool`; the command line is what is approved and
hashed into the receipts. Its output is redacted and capped.

```sh
chaperone run --tool send_report --policy chaperone.yaml -- ./scripts/send.sh
```

| Crate | Contents |
| --- | --- |
| `chaperone-core` | policy gate, secret scrubber, receipt chain |
| `chaperone-cli` | the `chaperone` binary |
| `chaperone-rs` | Rust SDK facade |

It runs on its own, with no third-party crates and no other service.

```sh
make verify
cargo run -p chaperone-cli -- policy check examples/chaperone.yaml
echo 'password=hunter2' | cargo run -p chaperone-cli -- scrub
```

## A server as a command

```sh
chaperone mcp-to-cli --out ./mail --policy chaperone.yaml -- npx some-mcp-server
./mail/mcp send_email '{"to": "a@example.com"}'
```

This writes a small script and a `SKILL.md` with one line for each tool, so an
agent need not load every schema. Each call starts the server, goes through
`wrap-mcp` and ends it, so the policy, approval, redaction and receipts are the
proxy's. Know these:

- The repeat and rate caps carry from one call to the next: `call`, `run` and
  `gate` count them in a `caps-*` file beside the default receipt logs, one for each
  policy file. A call that cannot be counted is denied. Anyone who can delete
  that file resets the counts.
- Tool descriptions come from the server. They are cut to one short line of
  ASCII and marked as the server's words, which lowers but does not remove the
  chance that an agent obeys them. Read the `SKILL.md` before using it.
- The server command is written into the script, so use absolute paths, and
  give secrets some other way.
- Arguments are checked by the server, not by the script.

## A skill's scripts behind the gate

```sh
chaperone wrap-skill ./mail-skill --name mail-gated --out ./mail-gated \
  --policy chaperone.yaml
./mail-gated/skill send.sh "a@example.com"
```

The skill is only read. `--out` must be a new directory; it gets a command and a
`SKILL.md`. Each executable file directly in `scripts/` runs through
`chaperone run` as the tool `<name>_<file>`, where the name is `--name` or the
skill's folder. Links, and names beyond letters, digits, `_ . -`, are refused.
Without `--policy`, each call
reads the default policy under the caller's `HOME`,
`.config/ac.zeo/chaperone/chaperone.yaml`. Receipts go to
`Library/Logs/ac.zeo/chaperone/` on macOS or
`.local/state/ac.zeo/chaperone/logs/` on Linux there. Know these:

- This routes calls; it is not a sandbox. Running a script directly, or
  following the original `SKILL.md`, skips the gate.
- A script runs in the caller's working directory, not in the skill's folder. It
  must find its own files from its path, such as with `dirname "$0"`.
- The scripts are not copied, so a later change to one takes effect.
  Run `wrap-skill` again after adding or renaming one.
- There is no check of single arguments and no memory ceiling. The limits of
  `chaperone run` apply: no standard input, and a timeout ends the script but
  not necessarily what it started.

## Where files are kept

All under `HOME`. Releases up to v0.0.3 used other places.

| What | Now | Up to v0.0.3, macOS | Up to v0.0.3, Linux |
| --- | --- | --- | --- |
| Default policy | `.config/ac.zeo/chaperone/` | `Library/Application Support/ac.zeo/chaperone/` | `.config/chaperone/` |
| Shared cap counts | macOS `Library/Application Support/ac.zeo.chaperone/`, Linux `.local/share/ac.zeo/chaperone/` | `Library/Logs/ac.zeo/chaperone/` | `.local/state/chaperone/` |
| Receipts | macOS `Library/Logs/ac.zeo/chaperone/`, Linux `.local/state/ac.zeo/chaperone/logs/` | unchanged | `.local/state/chaperone/` |

An old policy or old counts are still used while the new place has none, and an
old default policy is named as deprecated. `chaperone migrate-paths` copies the
policy, counts and receipts across. It replaces nothing and removes nothing, and
it refuses a default policy that is a link: link the new path to your policy
yourself, then run it again, before removing old files. Stop running wrappers first: one that
is still running keeps counting in the old place. A v0.0.3 binary reads only the
old places.

## Claude Code, Codex and Agy

The proxy and the commands Chaperone writes do not differ between agents.

**MCP.** Each registers a stdio server the same way. Give absolute paths, and
register the proxy, not the server:

```sh
claude mcp add mail -- chaperone wrap-mcp --policy /abs/chaperone.yaml -- npx some-mcp-server
codex  mcp add mail -- chaperone wrap-mcp --policy /abs/chaperone.yaml -- npx some-mcp-server
agy    mcp add mail -- chaperone wrap-mcp --policy /abs/chaperone.yaml -- npx some-mcp-server
```

**Skills.** `wrap-skill` and `mcp-to-cli` write `name` and `description` only.
The name is lowercase letters, digits and single hyphens, up to 64; name `--out`
the same. They are found in:

| Agent | For one project | For the user |
| --- | --- | --- |
| Claude Code | `.claude/skills/` | `~/.claude/skills/` |
| Codex | `.agents/skills/` | `~/.agents/skills/` |
| Agy | `.agents/skills/` (also `.agent/`, `_agents/`, `_agent/`) | `~/.gemini/config/skills/` |

**`HOME` matters.** Without `--policy`, the policy is read from under `HOME`, and
the repeat and rate caps of `run`, `call` and `gate` are always counted there. An
agent started with its own `HOME` gets its own counts, and `--policy` does not
change that.

**What was run.** On 2026-12-25, on macOS, a stand-in MCP server behind
`wrap-mcp` was called from Claude Code 2.1.358 (`claude -p` with
`--mcp-config`) and Codex 0.167.1 (`codex exec` with `-c` overrides). In both,
an allowed call returned with its password redacted, a tool the policy did not
list was refused without reaching the server, and the receipts verified.

`codex exec` cancelled both calls before they reached Chaperone until the
server was given `default_tools_approval_mode="approve"`. That turns off Codex's
own question for every tool of that server and leaves the decision to the
policy, so set it only on a server entry that goes through `wrap-mcp`.

On 2026-12-29 the `mcp add` command above, and the longer one in the studio media
pack's skill, were run with Claude Code 2.1.358, Codex 0.167.1 and Agy 1.6.4,
each against an empty throwaway configuration (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`
and, for Agy, `HOME`), with placeholder paths. All three stored the command and
its arguments unchanged. No server was started, so this shows registration only.

No tool call was tried in Agy. For the skills the packs ship, on 2026-12-25: with
their folders in a project's own skill folder, Claude Code 2.1.358 and Codex
0.167.1 listed them from a link, and Agy 1.6.4 from a copy but not a link. The
folders under `HOME` were not tried.

On 2026-12-29, from the social pack's skill linked into a project's skill folder,
Claude Code 2.1.358 and Codex 0.167.1 (with the approval setting above) each
called `publish_status` through `wrap-mcp` and got `not_started`. It reads the
local ledger only. The same day each also called `recraft_balance` through the
studio media pack's skill and got `RECRAFT_API_KEY is not set`: the key was
unset and `server.py` was registered without `launch.py`, so nothing was sent to
Recraft. No other pack tool has been called through a skill, and Agy has made no
tool call.

## Secrets from OpenPassword

[OpenPassword](https://openpassword.ai) can keep a secret on its own side and
make the call for the agent. Where what you need is one of its connections or a
remote MCP server it holds, put Chaperone in front of its MCP server. No
upstream secret then has to be in the environment of the agent, Chaperone or the server:

```sh
chaperone wrap-mcp --policy examples/openpassword-mcp.yaml -- openpassword mcp
```

- [The example policy](examples/openpassword-mcp.yaml) lets the tools that only
  read run, asks before `chat` and `invoke`, and denies the rest.
- The broker adds the tools of remote MCP servers as `server__tool`. They are
  denied until you list them.
- `openpassword mcp` uses its own grant, chosen by `OPENPASSWORD_AGENT` and
  `OPENPASSWORD_BROKER`. That grant still needs protecting.

On 2026-12-29, on macOS, this was run with `openpassword` 0.5.16, an empty
`HOME` and no reachable broker. Its seven built-in tools were listed through
Chaperone, `whoami` reached it, `invoke` was refused for want of a terminal to
ask on, an unlisted `server__tool` name was denied, and the receipts verified. No
call has reached a broker.

A server that needs the value itself can be started by OpenPassword, after its
owner approves. This does put the secret in the server's environment:

```sh
openpassword secret exec --agent my-agent --secret API_KEY=my-api-key \
  --purpose "run the mail MCP server" -- \
  chaperone wrap-mcp --policy chaperone.yaml -- npx some-mcp-server
```

- The server gets the value; the model does not. Redaction of results still
  applies, and is heuristic: a server that echoes its secret may not be caught.
- Waiting for approval is reported on stderr and leaves the MCP stream clean. A
  client with a short start-up timeout may give up first. Without approval
  within `--wait`, nothing starts.
- The running server keeps the value after the grant expires or is revoked,
  until it exits.
- This is optional. Any other way of setting the environment works too.

This rests on `openpassword secret exec` 0.5.11 passing stdin and stdout through,
as its maintainer reports from the source. It has not been run end to end here.

## Secrets from the macOS Keychain

No plugin is needed here: start the server through a shell that reads the
item, so the value reaches the server and not Chaperone itself.

```sh
chaperone wrap-mcp --policy chaperone.yaml -- /bin/sh -c '
  API_KEY=$(/usr/bin/security find-generic-password -s my-api-key -w </dev/null) || exit
  export API_KEY
  exec "$@"' sh npx some-mcp-server
```

- If the item cannot be read, the server does not start.
- macOS may ask for access in a dialog, which an unattended agent cannot answer.
- Once `security` is allowed to read an item, so is anything else run by you that
  calls it. This keeps the value out of files and the command line, not away
  from the agent's own shell.
- As above, redaction of results is heuristic.

The shell wrapper was tried with a stand-in for `security`; it has not been run
against a real Keychain item here.

## Approval signed ahead of time

For a call nobody will be at a terminal for, the operator can approve it ahead
with an SSH key:

```yaml
tools:
  publish:
    mode: confirm
    approval_signers: /etc/chaperone/allowed_signers
    approval_dir: /var/lib/chaperone/approvals
```

The signers file is `ssh-keygen`'s: a line such as
`operator namespaces="chaperone-approval-v1" ssh-ed25519 AAAA...`. The
statement is one line of JSON, keys sorted, no spaces, saved as
`<input_sha256>.json` in the folder and signed beside itself:

```json
{"approval_id":"ep-01","input_sha256":"<64 hex>","not_after":"2026-01-02T00:00:00Z","not_before":"2026-01-01T00:00:00Z","schema":"chaperone.approval/v1","signer_id":"operator","tool":"publish"}
```

```sh
ssh-keygen -Y sign -f operator_key -n chaperone-approval-v1 <input_sha256>.json
```

`input_sha256` is the hash of the call's arguments as Chaperone encodes them;
the refusal of an unapproved call prints it, so a first attempt tells you what to
sign. Know these:

- Such a tool never asks on a terminal. A missing, expired, wrong or used
  statement denies.
- One statement runs one call. A `<hash>.used` file in the folder says it was
  used, even if the call then failed.
- It needs `--receipts-v2`; the receipt names the approval, signer and key.
- **The supported set-up runs Chaperone as a different user from the agent.**
  The policy, the signers file and the approval folder, and every folder above
  them, must be ones the agent's user cannot write, by ownership, mode or ACL.
  Chaperone's user needs to write the approval folder; the operator puts
  statements there. Every instance that serves the same tools must share that one
  folder.
- **Under one shared user there is no one-use guarantee.** The agent could delete
  a `.used` file, rewrite the policy, or run the server without Chaperone.
- A signers file or folder that group or others can write is refused. That is a
  catch for mistakes, not proof of the boundary above.
- A signature only shows that the key was used. Keep the private key where the
  agent cannot use it. Nothing here requires or checks a touch on a hardware key.
- What is signed is the arguments. A file they name can change afterwards unless
  the arguments hold its hash and the tool checks it.

## Is there a newer release?

```sh
chaperone upgrade --check
```

It asks GitHub for the tagged releases through `/usr/bin/curl`, prints what it
found and changes nothing. Exit status 0 means nothing newer is tagged, 1 that
something is, and 2 that it could not tell. Tags with a suffix, such as
`-rc.1`, are not counted. This is the only command in which Chaperone itself
uses the network.

## Limits

- Policy files use a small YAML subset; anything else is rejected.
- On macOS, release builds before and after group commit (`83989bb` and
  `7fbd55d`) both peaked at about 2.7 MiB of sampled proxy RSS for small
  calls, one at a time or 32 in flight. With 1 MiB of argument data per call
  and 8 in flight, sampled peaks ranged from 41 to 52 MiB before group commit
  and 52 to 57 MiB after it. The comparison used three runs per build and
  sampled only the proxy process. An earlier macOS comparison measured
  77 MiB before group commit and 67 MiB after. Both comparisons exceeded
  the 5 MiB target for large arguments, and the change in peak RSS varied
  across comparisons.
- `read-only` depends on the caller knowing a call's effect from a source the
  operator trusts.
- Scrubbing is heuristic. Short, low-entropy or hex-only secrets with no
  telling name are not detected, and some harmless text is redacted.
- The approval prompt needs a terminal the proxy has to itself. A full-screen
  client on the same terminal competes for your keystrokes; with no terminal,
  calls that need approval are denied. Other messages wait while it is asking.
- Sampling, roots and elicitation are not supported: server requests other than
  `ping` are refused.
- A signed link to a generated file can look like a secret and arrive broken.
  A tool's `signed_url_hosts: cdn.example.com,files.example.com` stops the
  random-looking-text rule from applying to the query strings of `https` URLs on
  exactly those hosts, in that tool's `wrap-mcp` results. It is off unless set.
  The risk: a secret that only looks random, in such a query, reaches the model,
  including one the server puts there. Every other rule still applies, so a link
  whose query holds a `token=` or a known key prefix is still redacted.
  `chaperone run` ignores the setting.
- A tool's `allowed_url_path_hosts: www.instagram.com,youtu.be` does the same
  for the path of an `https` URL, so that a permalink arrives whole. Hosts are
  matched exactly, so list `www.` names too. A path runs through `;` and `,`, so
  text joined to a link by one of them counts as part of it. A secret that only looks random,
  in such a path, reaches the model.
- The same rule redacts some long file paths and URL paths, such as a permalink,
  and `signed_url_hosts` does not cover those. This is deliberate: a secret can
  look like a path. A tool that must hand something back should return a short
  id or a hash.
- Image and audio blocks cannot be scanned, so they are withheld unless you
  pass `--pass-media`. Passed media still counts toward the output
  ceiling; a result over it loses its media, so raise `max_output_bytes` for
  image tools. The server's stderr is redacted line by line unless you
  pass `--pass-server-stderr`. A list's `nextCursor` is returned unchanged.
- Only stdio MCP is handled, not HTTP.
- `run` gives the command no stdin, reads its output as UTF-8 and prints it
  after it ends. On timeout it kills the command itself; processes the command
  started may keep running. It has no memory ceiling.
- Redacting by field name can change the type of a value (a numeric `tokens`
  field becomes a string).
- The loop breaker of `wrap-mcp` (without `--share-caps`) forgets its counts on a
  restart. It caps repeats;
  it does not return an earlier result for the same key.
- A receipt is synced to disk before and after each allowed call.
  Calls that are waiting together share a sync. The cost follows the disk's
  sync time. On the measured macOS disk, with a sync of about 4 ms, it was
  under 1 ms per call with 32 or 64 in flight, about 1.0 to 1.2 ms with 8, and
  about 8 to 9 ms for a lone call, which pays for two syncs itself. On a busy
  machine syncs were slower and these figures were often exceeded.
- A receipt chain detects edits inside the log. Detecting a cut-off tail or a
  full rewrite needs the head hash kept somewhere else.
- `--receipts-v2`, on `wrap-mcp`, `run`, `call` and `gate` (and on `mcp-to-cli`
  and `wrap-skill`, for the calls their commands make), writes the proposed v2
  receipts, which name each
  attempt and record calls left unanswered as uncertain. A
  tool result then carries its attempt's id in
  `_meta["ac.zeo.chaperone/attempt_id"]`, covered by the output hash; `call`
  prints only the content, so it does not show it. It is off by default,
  and a log holds one version. `run` records a command that could not be started as
  not dispatched, and one that timed out or was ended by a signal as uncertain.
  A message that could not be queued for the server
  is recorded as uncertain too, not as never dispatched.
- The receipt writer targets macOS and Linux.

MIT licensed.
