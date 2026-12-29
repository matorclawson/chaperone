# chaperone-pack-studio-media

An MCP server for the media providers of the DuckTyper studios, to run behind
`wrap-mcp`. It uses Python's standard library and nothing else.

| Tool | Arguments, besides `out` |
| --- | --- |
| `elevenlabs_tts` | `voice_id`, `text`, `model_id`? (`eleven_v3`), `previous_text`?, `next_text`? |
| `elevenlabs_sound` | `text`, `duration_seconds`?, `prompt_influence`?, `model_id`?, `output_format`? |
| `rime_tts` | `speaker`, `model_id`, `text`, `speed_alpha`? |
| `speechmatics_align` | `audio`, `language`? |
| `recraft_image_to_image` | `image`, `prompt`, `strength`, `negative_prompt`?, `style`?, `random_seed`? |
| `recraft_vectorize` | `image` |
| `recraft_remove_background` | `image` |
| `nanobanana_image` | `prompt`, `image`?, `model`?, `aspect_ratio`?, `image_size`? (writes jpeg) |
| `recraft_balance` | none; writes `{"credits": n}`, the balance, and returns it as `balance_units` |

`out`, `audio` and `image` are paths relative to `CHAPERONE_MEDIA_ROOT`, with
no links (symbolic or hard), hidden names or `..`. An output must not exist yet.
This assumes that only you can rename or move the folders under the root and
those holding it: a folder moved out while a call has it open takes that call's
files with it. The result is the output's size and SHA-256, with the
input's SHA-256 where there is one; `speechmatics_align` writes the json-v2
transcript to `out`.

## Cost

Where the provider says what a call used, the result has
`"cost": {"unit": ..., "amount": ..., "basis": "reported"}`. No `cost` means
unknown, not free. See [COSTS.md](COSTS.md).

## Run it

```sh
export CHAPERONE_MEDIA_ROOT=/absolute/path/to/episode
chaperone wrap-mcp --receipts-v2 --share-caps --policy chaperone.yaml -- \
  python3 /absolute/path/to/launch.py elevenlabs rime
```

Name only the providers the job needs; with none, all five keys are required.
`chaperone call` takes `--receipts-v2` too.

### Keys

No key is read from a file. `launch.py` takes each one from the environment or,
if it is not there, from the macOS Keychain item `ducktyper.<variable>`:
`ELEVENLABS_API_KEY`, `RIME_API_KEY`, `SPEECHMATICS_API_KEY`,
`RECRAFT_API_KEY`, and `GEMINI_API_KEY` for `nanobanana`.

The server holds each raw key and sends it to the provider. It is not yet wired
to send its requests through OpenPassword under a revocable grant. At commit
`506e16d` OpenPassword has:

- `stored_secret.call`, which relays a request to one HTTPS origin its owner
  names and adds the key there. It could serve a provider with no operations of
  its own, such as ElevenLabs, Rime, Speechmatics or Recraft.
- `gemini.image.generate` and `gemini.image.edit`. This pack does not call them.
- `openpassword host proxy`, for model routes only, so pointing this pack's
  addresses at it would not work.

The relay is not a change of address: a call names the method, path, headers and
body, and the answer's body comes back as base64. A `GET` runs at once; every
other method waits for the owner to approve that exact request. A grant bound to
an enrolled computer sends at most 64 KiB a call,
counting the whole encoded request, so a file in it must be smaller.

`openpassword secret exec` keeps a key out of files and asks its owner first,
but it hands the raw key to the process, and revoking the approval afterwards
does not take the key back. To start Chaperone that way:

```sh
openpassword secret exec --agent my-agent --secret RIME_API_KEY=my-rime-key \
  --purpose "speak an episode" -- \
  chaperone wrap-mcp --receipts-v2 --share-caps --policy chaperone.yaml -- \
  python3 /absolute/path/to/launch.py rime
```

## As an agent skill

[SKILL.md](SKILL.md) tells Claude Code, Codex and Agy how to use this pack. For
Claude Code or Codex, link the whole folder, under its own name, into the
agent's skill folder (`~/.claude/skills/` or `~/.agents/skills/`):

```sh
ln -s /absolute/path/to/packs/chaperone-pack-studio-media ~/.claude/skills/chaperone-pack-studio-media
```

Agy did not list a linked folder, so copy it instead, and copy it again after an
update (`~/.gemini/config/skills/`):

```sh
mkdir -p ~/.gemini/config/skills
cp -R /absolute/path/to/packs/chaperone-pack-studio-media ~/.gemini/config/skills/
```

On 25 December 2026, with the folders in a project's own `.claude/skills/` or
`.agents/skills/`, Claude Code 2.1.358 and Codex 0.167.1 listed the skill from a
link, and Agy 1.6.4 from a copy. The folders under your home were not tried, nor
was a pack's tool called from any of the three through its skill.

On 29 December 2026, with the folder linked into a project's skill folder,
Claude Code 2.1.358 and Codex 0.167.1 (with `default_tools_approval_mode`, see
the repository README) each called `recraft_balance` through this skill. The key
was unset and `server.py` was registered without `launch.py`, so each got
`RECRAFT_API_KEY is not set`, no request was sent and no file was left. The
receipts verified. Agy has made no call.

## What the gate does and does not do

- The shipped policy lets all nine tools run unattended, at most 30 calls a
  tool and 2 identical ones a minute. There is no limit on total spend. Set a
  tool to `confirm` or `dry-run` to change that.
- With `--share-caps`, as above, those counts are shared by every wrapper using
  the same policy file. Without it each wrapper process counts alone, and a
  restart forgets.
- A receipt's input hash covers the arguments, so paths, not file contents. The
  result's hashes cover the contents.
- A provider's answer counts only if it is complete: a cut one, or one that
  ends only when the connection does, is `uncertain` for a request that was
  sent with a body.
- If a request may have reached a provider and no answer came back, the server
  ends without replying, and the v2 receipt says `uncertain`. Start it again;
  do not repeat the call without checking with the provider. Calls still
  waiting then are recorded as uncertain too.
- Once a provider has accepted a request, any later failure is `uncertain` too:
  an oversized or unreadable answer, a failed download or a failed write. So is
  an HTTP 408 or 5xx answer to a sent request. The server's stderr says which,
  with the Speechmatics job id where there is one. Check the provider's history
  or usage page before repeating.
- Any other HTTP error status is a `tool-error`.
- Outputs and the folders made for them are readable by you alone (modes 0600
  and 0700, less your umask). Existing folders keep their modes.
- This keeps keys out of files, results and the model's context. It does not
  stop a process run by you from reading the Keychain or calling a provider
  directly.

## Not yet verified

The tests replace the network and `security`. No call has been made to a real
provider, and no real Keychain item has been read. The request shapes follow
the adapters in dt-animationstudio, except that `speechmatics_align` calls the
REST API where the adapter uses the SDK, and `recraft_vectorize` uploads the
file where the adapter sends a data URL.

The studios still read their keys from `.env` files; this pack changes nothing
there until they call it. [MIGRATING.md](MIGRATING.md) maps each of their calls.
