# Changelog

## [Unreleased]

## v0.0.5 (2027-01-02)

Still built from source. What the program does is unchanged since v0.0.4: this
release adds tests, and apart from them changes only version numbers and docs.

- More tests of what is refused, and of the reason given, in the core crate, the
  command line, the packs, the receipt sink and the Revolut importer.
- The README gives the Homebrew install line.

### Not yet shown

- No `openpassword mcp` call has gone through Chaperone with a real broker.
- The cost fields and header come from the providers' documentation; no live
  call has been made. The connectors have run against a faked network only.
- `upgrade --check` has not been run on Linux, or against a newer release than
  its own.
- Agy has made no tool call.
- Signed approval has not been tried with two users on macOS.
- The gate is not a sandbox. See "Limits" in `README.md`.

## v0.0.4 (2026-12-30)

Still built from source.

- The studio media pack's README no longer gives an `openpassword secret exec`
  recipe either. Its keys come from the environment or the macOS Keychain.
- The README no longer gives an `openpassword secret exec` recipe for a server
  that needs a key: it leaves the raw key in the server's environment. There is
  no replacement until OpenPassword has an API proxy.
- A test runs `examples/openpassword-mcp.yaml` in front of a stand-in broker that
  puts made-up secrets in results, errors and stderr, and finds none of them in
  what the client gets, on stderr or in the receipt log. Redaction is heuristic:
  this covers those shapes, not every secret.
- `examples/openpassword-mcp.yaml` and the README show Chaperone in front of
  `openpassword mcp`, so that no upstream secret reaches the agent's side. Run
  without a broker only.
- **Moved files.** The default policy is now
  `~/.config/ac.zeo/chaperone/chaperone.yaml`, shared cap counts moved out of the
  log folder, and Linux receipts moved under `ac.zeo`. Old files are still used
  while the new place has none. `chaperone migrate-paths` copies them across.
  See "Where files are kept" in `README.md`.
- The studio media and social pack READMEs now say that both packs hold raw
  provider keys and do not yet send their requests through OpenPassword, and
  what its `stored_secret.call` relay would and would not cover.
- `docs/openpassword-proxy-contract.md` proposes what the packs need from an
  OpenPassword API proxy. None of it is built.
- Claude Code and Codex each called the social pack's `publish_status` through
  its skill, and the studio media pack's `recraft_balance`, which was refused for
  want of a key before any request. No other pack tool has been called that way,
  nothing has been published, and Agy has made no tool call.
- The Dostoevsky sink has now been run by hand, on macOS, against the gateway
  build released as `v0.6.0-alpha.2`, on loopback over `http` and over `https`
  with a self-signed certificate. `sink.py` is unchanged. Retention was not
  tried, and there is no `v0.6.0` GA build to try. See its README.
- Tests check that each shipped pack policy names exactly the tools its server
  serves.
- The README's `claude mcp add` and `codex mcp add` commands were run, and it now
  says what they showed.

### Not yet shown

- No `openpassword mcp` call has gone through Chaperone with a real broker.
- The cost fields and header come from the providers' documentation; no live
  call has been made. The connectors have run against a faked network only.
- `upgrade --check` has not been run on Linux, or against a newer release than
  its own.
- Agy has made no tool call.
- Signed approval has not been tried with two users on macOS.
- The gate is not a sandbox. See "Limits" in `README.md`.

## v0.0.3 (2026-12-27)

Still built from source.

- `chaperone upgrade --check` says whether a newer release is tagged, and changes
  nothing. It reads GitHub's releases through `/usr/bin/curl`; no other command
  uses the network.
- Studio media results report what a call used as
  `cost: {unit, amount, basis}`, where the provider says: Recraft images,
  ElevenLabs speech and sound, and Gemini images. Without `cost` it is unknown.
  Amounts are the provider's units, not money. See the pack's `COSTS.md`.
- **Changed result names** in the studio media pack: Recraft image results no
  longer have `credits` (see `cost`), and `recraft_balance` returns
  `balance_units`. The file it saves is unchanged.
- `recraft_balance` refuses a balance that is not a finite number.

### Not yet shown

- The cost fields and header come from the providers' documentation; no live
  call has been made. The connectors have run against a faked network only.
- `upgrade --check` has not been run on Linux, or against a newer release than
  its own.
- No pack tool has been called through its skill, and Agy has made no tool call.
- Signed approval has not been tried with two users on macOS.
- The gate is not a sandbox. See "Limits" in `README.md`.

## v0.0.2 (2026-12-26)

Documentation and version numbers only: the gate, bindings and packs behave as
in v0.0.1. Still built from source.

- The README records what ran in Claude Code and Codex: `wrap-mcp` in front of a
  stand-in server, and the approval setting `codex exec` needed.
- Claude Code and Codex listed the packs' skills from a linked folder, and Agy
  from a copied one. The pack READMEs tell Agy users to copy it.

### Not yet shown

- No pack tool has been called through its skill, and Agy has made no tool call.
- The connectors have run against a faked network only.
- Signed approval has not been tried with two users on macOS.
- The gate is not a sandbox. See "Limits" in `README.md`.

## v0.0.1 (2026-12-25)

First tagged release, and an early one: build it from source. Nothing is
published to a package registry.

### The gate

- `wrap-mcp` puts a policy gate in front of a stdio MCP server: allow, confirm
  or deny per tool, repeat and rate caps, redaction and caps on results, and a
  hash-chained receipt log.
- `run` does the same for one command. `gate` decides calls for a program.
- `call` and `mcp-to-cli` use an MCP server's tools as commands.
- `wrap-skill` runs a skill's scripts through the gate.
- Receipts v2 (`--receipts-v2`, proposed format) name each attempt and record
  calls left unanswered as uncertain.
- A `confirm` tool can be approved ahead of time with a statement signed by an
  SSH key, for one call.

### Bindings and packs

- `pychaperone` and `chaperone.js`, with `harden`.
- `@chaperone/cards` renders approval and result cards.
- Packs for publishing to YouTube, X, LinkedIn, Instagram and Bluesky, for the
  DuckTyper studios' media providers, and for importing Revolut fixtures. The
  shipped social policy denies the X, LinkedIn, Instagram and Bluesky posts
  until you turn them on.
- The social and studio media packs each ship a `SKILL.md`.
- An optional sink that copies receipts into Dostoevsky.

### Not yet shown

- In Claude Code and Codex, only `wrap-mcp` in front of a stand-in server has
  been run. No skill has been loaded in an agent, and Agy has not been tried.
- The connectors have run against a faked network only.
- Signed approval has not been tried with two users on macOS.
- The gate is not a sandbox. See "Limits" in `README.md`.
