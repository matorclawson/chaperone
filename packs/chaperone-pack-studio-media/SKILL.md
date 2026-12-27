---
name: chaperone-pack-studio-media
description: Recraft image redraw, vectorize, background removal and balance, Gemini images, ElevenLabs and Rime speech and sound, and Speechmatics word timings, run through a policy gate with keys kept out of the model's context. Use when asked to make or edit an image or audio file with one of these providers.
---

# Media with chaperone-pack-studio-media

`PACK` below is the folder that holds this file. Read `PACK/README.md` for the
arguments of each tool, the keys and what has not been verified: **no call has
been made to a real provider with this pack yet.**

## Set up, once

Register the server behind Chaperone, never on its own. Use absolute paths, and
name only the providers you need. The same command line works after
`claude mcp add`, `codex mcp add` and `agy mcp add`. For Recraft alone:

```sh
claude mcp add recraft -- env CHAPERONE_MEDIA_ROOT=/abs/episode \
  chaperone wrap-mcp --receipts-v2 --share-caps --policy PACK/chaperone.yaml -- \
  python3 PACK/launch.py recraft
```

The other names are `elevenlabs`, `rime`, `speechmatics` and `nanobanana`. The
tools of a provider that was not named are listed but refuse: `launch.py` removes
its key, even one already in the environment. Never put a key on that line.

## Call

- Every call takes `out`, a new file under the media root. Inputs are paths under
  that root too: copy a file there first.
- The result gives the size and SHA-256. Read the file at `out`.
- `cost`, where present, is what the provider says the call used, in `unit`.
  Without it the cost is unknown, not zero.
- **These calls spend provider credits.** The shipped policy runs them without
  asking, within per-minute caps and with no limit on total spend.
- If the server ends without answering, or a receipt says `uncertain`, the work
  may have been done and charged. Do not repeat the call; ask the person to check
  the provider's history.
- Do not change the policy or call a provider some other way when a call is
  refused. Say what was refused.

| Tool | For |
| --- | --- |
| `recraft_image_to_image` | redraw an image from a prompt, with a `strength` from 0 to 1 |
| `recraft_vectorize` | raster to SVG |
| `recraft_remove_background` | cut out the background |
| `recraft_balance` | credits left |
| `nanobanana_image` | generate or edit an image with Gemini |
| `elevenlabs_tts`, `rime_tts` | speech |
| `elevenlabs_sound` | sound effects |
| `speechmatics_align` | word timings for audio |
