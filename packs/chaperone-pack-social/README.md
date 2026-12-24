# chaperone-pack-social (proposed)

The publish contract for `youtube`, `linkedin`, `instagram` and `x`, and the
ledger that makes a repeated call safe. **No network operation exists yet:**
there is no server, and nothing here can publish.

## Call

An MCP server over stdio, run as
`chaperone wrap-mcp --receipts-v2 --policy chaperone.yaml -- ...`.

| Tool | Fields, besides `account` and `idempotency_key` |
| --- | --- |
| `youtube_upload` | `video`, `title`, `description` (chapters included), `privacy`, `made_for_kids`, `tags`?, `category_id`?, `language`? |
| `youtube_update` | `video_id`, any of `title`, `description`, `privacy`, `tags` |
| `youtube_thumbnail` | `video_id`, `image` |
| `youtube_caption` | `video_id`, `captions_file`, `language`, `name` (one call, and key, for each track) |
| `youtube_playlist_add` | `video_id`, `playlist_id` |
| `linkedin_post` | `text`, `media`?, `title`? |
| `instagram_publish` | `kind` (`reel`, `image`, `carousel`), `caption`, `media` |
| `x_post` | `text`, `media`?, `reply_to`? (for threads) |

- `account` is a configured name, never a token or a network id.
- Media are paths under `CHAPERONE_MEDIA_ROOT` on the same machine. `media` is a
  list of paths.
- `idempotency_key`: 1 to 128 of `A-Za-z0-9_.:-`, one for each post, target and
  revision. Store it before the first call.
- Scheduling stays with the caller.

## Outcome

The result's text is one JSON object:

| `state` | Also | Meaning |
| --- | --- | --- |
| `published` | `remote_id`, `url`?, `shortcode`? | The network confirmed it. |
| `failed` | `reason` | The network refused it. Use a new key to try again. |
| `unknown` | `reason` | It may be live. Check the network before anything else. |

**Anything else is `unknown`**: no reply, a closed pipe, or a reply that is not
this JSON, such as a refusal by the gate. Calling again with the same key is
safe in every case: it returns what the ledger holds, or runs the call if it
never started. A new key for an `unknown` post can publish it twice.

## Status

`publish_status` takes only `idempotency_key`, only reads the ledger, and is the
one tool without `account`. It answers `published`, `failed`, `unknown` (the
call was claimed and has no result, or is still running) or `not_started`
(nothing is held for the key). After a reply that is not an outcome, such as a
refusal by the gate, ask it: `not_started` means nothing was sent, once no call
with that key is still waiting. If `publish_status` is refused too, the state
stays `unknown`.

A `failed` recorded for a key is final: that key never later reads `published`.
A call with a used key and other contents is answered `unknown`
(`key_used_for_other_content`), because it says nothing about the first post.

## Ledger

`ledger.py` keeps the key, a digest of the fields and media contents, and the
outcome, in the SQLite file the server is given. The key is committed before
anything is sent. The same key with other contents is refused. An operator who
has checked the network settles an unknown key. A key is locked from before its
claim until its outcome is recorded, so one still being sent cannot be settled or
taken; the lock ends with the process that holds it:

```sh
python3 ledger.py --db publish.db settle KEY published --remote-id ID
python3 ledger.py --db publish.db settle KEY failed
```

## Receipts

A v2 receipt holds the tool name, hashes, the attempt id and the outcome. It
holds no remote id or URL, and `wrap-mcp` does not return the attempt id. Keep
`remote_id` and `url` from the result.

## Approval

Every publishing tool is `confirm`: Chaperone asks on a terminal and denies when
there is none. The pack ships no `allow-write` policy for publishing.

**Scheduled publishing is not designed into the runtime yet, and must not be
done by loosening the policy.** The Architect's ruling is that Chaperone itself
verifies the operator's approval of the exact post before it runs. Proposed:

- The operator signs a statement naming the idempotency key, the tool, the
  account, the ledger's content digest (fields and media contents) and a
  `not_before` and `not_after` time.
- Chaperone checks the signature against a public key the operator configured,
  rebuilds the digest from the call it is about to run, checks the time, and
  only then treats the call as approved. Anything else is denied.
- One approval runs one claim: the ledger's key is the single use.
- The signing key must need the operator to be present. A key an agent on the
  same machine can use approves nothing.
- The receipt records that the call was approved this way, and by which
  statement.

This needs a change in Chaperone's core. A short-lived OpenPassword grant bound
to the same digest is the other form the ruling allows.

## Open

- **Instagram images** are fetched by Instagram from a public URL. Where to
  host them is not decided.
- **Token renewal** for each network is not designed.
- **Permalinks.** Chaperone's redaction removes an Instagram permalink, and
  stays as it is. The pack will return `remote_id`, and `shortcode` as its own
  field for Instagram, and no permalink there.
