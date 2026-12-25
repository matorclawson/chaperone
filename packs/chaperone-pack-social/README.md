# chaperone-pack-social

The publish contract for `youtube`, `linkedin`, `instagram` and `x`, and the
ledger that makes a repeated call safe. Every tool below exists, except that
`instagram_publish` publishes Reels only. **All of it has run against a faked
network only: nothing has been published with it, and no credential read.**

## Run

```sh
export CHAPERONE_MEDIA_ROOT=/absolute/path/to/episode
export CHAPERONE_SOCIAL_LEDGER=/absolute/path/to/publish.db
export CHAPERONE_SOCIAL_ACCOUNT=prof-rod
chaperone wrap-mcp --receipts-v2 --share-caps --policy chaperone.yaml -- \
  python3 /absolute/path/to/server.py
```

One server serves one account. `YOUTUBE_CLIENT_ID`, `YOUTUBE_CLIENT_SECRET` and
`YOUTUBE_REFRESH_TOKEN` come from the environment, or from the Keychain items
`ducktyper.<account>.<variable>`. Google may force a video uploaded by an
unaudited API project to stay private.

The other networks take a ready access token, and this pack does not renew it:

| Network | Token | Also set | Lifetime |
| --- | --- | --- | --- |
| X | `X_ACCESS_TOKEN` (OAuth 2.0 user token; `tweet.write`, `users.read`, `media.write`) | | two hours unless issued with `offline.access`, by X's documentation |
| LinkedIn | `LINKEDIN_ACCESS_TOKEN` (`w_member_social` or `w_organization_social`) | `LINKEDIN_AUTHOR`, the person or organization URN; `LINKEDIN_VERSION`? (default `202611`) | not confirmed here |
| Instagram | `INSTAGRAM_ACCESS_TOKEN` (Facebook Login; the Instagram Login kind cannot upload a file) | `INSTAGRAM_USER_ID` | chosen when the token is configured |

## Call

An MCP server over stdio, run as
`chaperone wrap-mcp --receipts-v2 --policy chaperone.yaml -- ...`.

| Tool | Fields, besides `account` and `idempotency_key` (and `channel_id` for every `youtube_` tool) |
| --- | --- |
| `youtube_upload` | `video`, `video_sha256`, `title`, `description` (chapters included), `privacy`, `made_for_kids`, `tags`?, `category_id`?, `language`? (of the title and description), `audio_language`? (spoken) |
| `youtube_update` | `video_id`, at least one of `title`, `description`, `privacy`, `tags`; `audio_language`? |
| `youtube_thumbnail` | `video_id`, `image` (png or jpeg, 2 MiB at most), `image_sha256` |
| `youtube_caption` | `video_id`, `captions_file` (4 MiB at most), `captions_sha256`, `language`, `name` (one call, and key, for each track) |
| `youtube_playlist_add` | `video_id`, `playlist_id` |
| `linkedin_post` | `author` (URN), `text`, `media`? (one image or mp4), `media_sha256`?, `title`? |
| `instagram_publish` | `user_id`, `kind` (`reel`), `caption`, `media` (one mp4), `media_sha256` |
| `x_post` | `user_id`, `text`, `media`? (up to 4 images, or one mp4), `media_sha256`?, `reply_to`? (for threads) |

- `account` is a configured name, never a token or a network id.
- Media are paths under `CHAPERONE_MEDIA_ROOT` on the same machine. `media` is a
  list of paths, and `media_sha256` their digests in the same order.
- `idempotency_key`: 1 to 128 of `A-Za-z0-9_.:-`, one for each post, target and
  revision. Store it before the first call.
- `video_sha256` binds the approval to the contents. An empty file or one that
  differs is refused before anything is sent. Uploads send a private copy made
  while checking it, so a later change to the file does not reach the network.
  The copy needs as much free space as the file, in the temporary folder.
- Scheduling stays with the caller.

`youtube_update` reads the video and at once sends back what it does not change,
since YouTube clears or resets what an update leaves out. YouTube documents no
conditional write, so **an edit made elsewhere between that read and the write
is overwritten**. For that reason the shipped policy denies it; to accept the
risk, set it to `confirm`. A change of text needs the video's audio language,
read from the video or given as `audio_language`, or YouTube would set `en-US`. Making a video public or
unlisted drops its scheduled time. The refresh token needs the
`youtube.force-ssl` scope.

**Length limit under `confirm`.** Chaperone shows the whole call for approval
and denies one it cannot show in 2000 characters, the tool name and every field
included. So a long `description` is refused today, well under YouTube's 5000
bytes. It is not moved to a file, because then you would approve text you had not
seen. A caller's timeout must also cover the approval and the upload.

## The other networks

On all three, media is uploaded first and **nothing is public until the last
request**. A failure before it is `not_started`, so the same key can be used
again; an upload the network took is left unused there. Only that last request
can leave a key `unknown`.

- LinkedIn's markup characters in `text` are escaped, so the post reads as you
  approved it, except that `#` before a letter or digit is left to make a
  hashtag. A hashtag with `_` is sent as `#a\_b`; whether LinkedIn keeps it
  whole is not known. Mentions are not supported.
- A LinkedIn post over about 1,800 characters, like a long YouTube description,
  does not fit the approval prompt.
- LinkedIn video waits until LinkedIn reports it processed. If the token may not
  read that, the post is `not_started`.

Not checked against the live services, and not all of it against their
documentation: LinkedIn's image upload request, a person as LinkedIn author
(its examples use organizations), and X's limits for images.

## Outcome

The result's text is one JSON object:

| `state` | Also | Meaning |
| --- | --- | --- |
| `published` | `remote_id`, `url`?, `shortcode`? | The network confirmed it. |
| `failed` | `reason` | The network refused it. Use a new key to try again. |
| `not_started` | `reason`? | Nothing was published. The same key may be used again. |
| `unknown` | `reason` | It may be live. Check the network before anything else. |

When an upload's outcome is lost, the server ends without replying, so that the
receipt says `uncertain`. Start it again and ask `publish_status`.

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

`publish_close` also takes only `idempotency_key`. If nothing is held, it
records `failed` (`closed`) so that no later call with the key can publish;
otherwise it changes nothing and answers what is held, or `unknown` while the
key is in use. Use it to give up an attempt, such as one the gate always
refuses. It publishes nothing and needs no approval, so anyone who can call the
server can close a key that has not been used.

A key that a `youtube_` tool used before calls named `channel_id` keeps its
outcome: the same call, with or without the field, is answered from the ledger
and nothing is sent.

A `failed` recorded for a key is final: that key never later reads `published`.
A call with a used key and other contents is answered `unknown`
(`key_used_for_other_content`), because it says nothing about the first post.

## Ledger

`ledger.py` keeps the key, a digest of the fields and media contents, and the
outcome, in the SQLite file the server is given. The key is committed before
anything is sent. The same key with other contents is refused. An operator who
has checked the network settles an unknown key. A key is locked from before its
claim until its outcome is recorded, so one still being sent cannot be settled or
taken; the lock ends with the process that holds it.

The lock sits beside the ledger's real path, so a symbolic link to it takes the
same one, and a hard-linked ledger is refused. Keep the ledger on a local disk,
reached by one mount: `flock` over a network share, or two mounts of one folder,
is not covered. Do not move or replace the file while a server is running.

```sh
python3 ledger.py --db publish.db settle KEY published --remote-id ID
python3 ledger.py --db publish.db settle KEY failed
```

## Receipts

A v2 receipt holds the tool name, hashes, the attempt id and the outcome. It
holds no remote id or URL, so keep those from the result. Over `wrap-mcp` with
`--receipts-v2`, the result's `_meta["ac.zeo.chaperone/attempt_id"]` ties it to
its receipt; `chaperone call` prints only the content.

## Approval

Every publishing tool is `confirm`: Chaperone asks on a terminal and denies when
there is none. The pack ships no `allow-write` policy for publishing.

**Scheduled publishing is not designed into the runtime yet, and must not be
done by loosening the policy.** The Architect's ruling is that Chaperone itself
verifies the operator's approval of the exact post before it runs. Proposed:

- The operator signs a statement naming the tool, the idempotency key, a
  `not_before` and `not_after` time and Chaperone's own canonical
  `input_sha256`. Chaperone need not know this pack's ledger.
- Each media file's SHA-256 is a call argument, so the input hash covers the
  contents. The pack refuses a file that differs, as it reads it for upload.
- Chaperone verifies with `/usr/bin/ssh-keygen -Y verify`, namespace
  `chaperone-approval`: no crate, no hand-rolled signature code, no HMAC.
- Chaperone consumes the approval, under a lock, before it dispatches. The
  ledger is not the only single use.
- Policy stays `confirm` and names the signers file and a folder of statements.
  A missing, bad or used statement denies.
- The signers file and the policy must not be writable by the agent's user.
  Otherwise that user can simply write `allow-write`.
- The signing key must need the operator to be present. A FIDO `sk` key is the
  candidate; whether verification enforces a touch is not yet tested.
- Recording the approval in the receipt changes the v2 contract, which needs the
  Architect.

`chaperone-maintainer` owns the core change. A short-lived OpenPassword grant
bound to the same digest is the other form the ruling allows.

## Before live use

- **The shipped policy denies `x_post`, `linkedin_post` and
  `instagram_publish`.** Set one to `confirm` to use it.
- For those three the destination is in what you approve: `author` and
  `user_id` must match the server's settings, and X is asked whose the token is.
  For YouTube every call names `channel_id`, and the token must be for it. That
  check reads the channel, which the upload scope alone does not allow: the
  refresh token needs `youtube.force-ssl` or `youtube.readonly` too. The check says whose the
  token is, not that each `video_id` or `playlist_id` belongs to that channel;
  that is left to YouTube.
- **That unposted uploads stay unposted is assumed,** for X, LinkedIn and
  Instagram. It has not been established from their documentation, and releasing
  a key after a failed upload rests on it.

## Open

- **Instagram images and carousels** are fetched by Instagram from a public URL.
  Where to host them is not decided.
- **Token renewal** is not built. X's two-hour token makes this the first need;
  renewing it means storing a refresh token, which is a decision about where a
  program may write a secret.
- **Permalinks.** Chaperone's redaction removes an Instagram permalink, and
  stays as it is. The pack returns `remote_id`, and `shortcode` as its own field,
  and no permalink there.
