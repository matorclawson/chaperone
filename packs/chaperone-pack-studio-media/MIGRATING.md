# Switching the studios from `.env` keys to this pack

For the owners of dt-animationstudio and dt-broadcastingstudio. Read from their
`main` checkouts on 25 December 2026; check each file before changing it.

## Run one call

```sh
export CHAPERONE_MEDIA_ROOT=/absolute/path/to/episode
chaperone call elevenlabs_tts --receipts-v2 \
  --args '{"voice_id":"VOICE","text":"Hello","out":"ep1/hello.mp3"}' \
  --policy chaperone.yaml -- python3 /absolute/path/to/launch.py elevenlabs
```

- The result's text is JSON with `bytes` and `sha256`; read the file at `out`.
- A non-zero exit after a lost answer may mean the provider did the work. Check
  before calling again.
- `out` must not exist, so a cache check stays with the caller.
- Paths are relative to the media root: copy an input there first.

## Their calls

| Today (under `packages/`) | Tool | Change for the caller |
| --- | --- | --- |
| `audio/voice/src/adapters/tts-elevenlabs.ts` | `elevenlabs_tts` | same voice settings and default model |
| `audio/voice/src/adapters/tts-rime.ts` | `rime_tts` | resolve the speaker and model first; keep the bracketed-prefix guard |
| `audio/voice/src/adapters/asr-speechmatics.ts` | `speechmatics_align` | the result is the json-v2 file; map it as `mapResults` does |
| `audio/voice/src/scripts/generate-ambient.mjs` | `elevenlabs_sound` | pass its four settings |
| `cast-art-pipeline/.../recraftImageAdapter.ts` | `recraft_image_to_image` | keep its identity-lock checks; the pack accepts any strength from 0 to 1 |
| `cast-art-pipeline/.../recraftRemoveBackgroundAdapter.ts` | `recraft_remove_background` | a file in, a file out |
| `cast-art-pipeline/.../recraftVectorizeAdapter.ts` | `recraft_vectorize` | keep the padding, cropping and genuine-vector check |
| Gemini calls in `cast-art-pipeline/src/scripts` | `nanobanana_image` | pass `aspect_ratio` and `image_size` |
| their `GET /users/me` credit gates | `recraft_balance` | reads the number from the file |

## Not covered

- **Broadcasting's thumbnail edit** (`scripts/thumbnails/vendors.mjs`, Nano Banana
  served by Recraft) goes through ZEOconnect or a seat, holds no key, and has no
  tool here.
- **`cli/src/ops/doctor/preflight.mjs`** calls each provider to check a key,
  including a Speechmatics speech endpoint. There is no tool for that.
- **Spend limits** they enforce stay theirs: the pack only caps the call rate.

## When a studio has switched

Remove `ELEVENLABS_API_KEY`, `RIME_API_KEY`, `SPEECHMATICS_API_KEY`,
`RECRAFT_API_KEY` and `GEMINI_API_KEY` from its `.env` files, after the operator
has put each in the Keychain or an OpenPassword grant.
