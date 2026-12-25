---
name: chaperone-pack-social
description: Publish to YouTube, LinkedIn, Instagram Reels, X or Bluesky through a policy gate, with one idempotency key per post so a retry does not post twice. Use when asked to upload, post, update or caption content, or to check whether an earlier post went out.
---

# Publishing with chaperone-pack-social

`PACK` below is the folder that holds this file. Read `PACK/README.md` for the
fields of each tool, the credentials and what has not been verified: **nothing
has been published with this pack yet.**

## Set up, once

Register the server behind Chaperone, never on its own. Use absolute paths. The
same command line works after `claude mcp add`, `codex mcp add` and
`agy mcp add`:

```sh
claude mcp add social -- env \
  CHAPERONE_MEDIA_ROOT=/abs/episode \
  CHAPERONE_SOCIAL_LEDGER=/abs/publish.db \
  CHAPERONE_SOCIAL_ACCOUNT=my-account \
  chaperone wrap-mcp --receipts-v2 --share-caps --policy PACK/chaperone.yaml -- \
  python3 PACK/server.py
```

Never put a token or secret on that line. The server reads credentials from the
environment or the Keychain.

## Publish

1. Copy the media under the media root and take each file's SHA-256.
2. Choose the `idempotency_key` for this post, target and revision, and write it
   down before the first call.
3. Call the tool. A `confirm` tool is put to the person on a terminal, or needs
   an approval they signed; a `deny` tool is off.
4. After a refusal, an error or no answer, call `publish_status` with the same
   key before anything else.

| `publish_status` says | Do |
| --- | --- |
| `published` | Stop. Keep the id or URL. |
| `not_started` | Nothing was sent, once no call with the key is waiting. The key can be used again. |
| `failed` | The key is finished. Ask the person before a new one. |
| `unknown` | Do not post again, under any key. Ask the person to check the network. |

Do not change the policy, approve your own call, or publish some other way when
a call is refused. Say what was refused.
