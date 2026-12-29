# chaperone-pack-social

The publish contract for `youtube`, `linkedin`, `instagram`, `x` and `bluesky`,
and the ledger that makes a repeated call safe. Every tool below exists, except that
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
| Bluesky | `BLUESKY_APP_PASSWORD`, an app password, never the account one | `BLUESKY_IDENTIFIER`, the handle. The account must be on `bsky.social` | until revoked |
| Instagram | `INSTAGRAM_ACCESS_TOKEN` (Facebook Login; the Instagram Login kind cannot upload a file) | `INSTAGRAM_USER_ID` | chosen when the token is configured |

The server holds these raw tokens and sends them to the networks. It is not yet
wired to send its requests through OpenPassword under a revocable grant. At
commit `506e16d` OpenPassword has named operations for YouTube, LinkedIn,
Instagram, X and Bluesky, which are not the same as this pack's tools, and
`stored_secret.call`, which relays a request to one HTTPS origin its owner names
and adds a stored key there. This pack calls neither.
The relay is not a change of address: a call names the method, path, headers and
body, and the answer's body comes back as base64. A `GET` runs at once; every
other method waits for the owner to approve that exact request. A grant bound to
an enrolled computer sends at most 64 KiB a call,
counting the whole encoded request, so a file in it must be smaller.
`openpassword secret exec` also hands the raw value to the process.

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
| `bluesky_post` | `did` (the account's), `text`, `media`? (up to 4 images, 2,000,000 bytes each), `media_sha256`?, `media_alt`? |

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

On the other four, media is uploaded first and **nothing is public until the last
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
(its examples use organizations), and X's limits for images. Bluesky's requests
follow its published lexicons and were not run against it.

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

**Bluesky.** URLs in `text` are made clickable, up to the first space, bracket
or quote (percent-encode one that belongs to the address); mentions, hashtags, replies and
video are not built. An image is uploaded as it is, **with any location or camera
data in it**, so strip that first. The server enforces the 300-grapheme limit, and
a post it rejects uses up its key.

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

Every publishing tool is `confirm` or `deny`; the pack ships no `allow-write`
policy for publishing. A `confirm` tool asks on a terminal and is denied when
there is none.

### Publishing with nobody at a terminal

Chaperone can instead check a statement the operator signed for that exact call:
see "Approval signed ahead of time" in the
[main README](../../README.md#approval-signed-ahead-of-time). For this pack:

```yaml
tools:
  youtube_upload:
    mode: confirm
    approval_signers: /etc/chaperone/allowed_signers
    approval_dir: /var/lib/chaperone/approvals
```

Add the two lines to each tool that should run this way; such a tool no longer
asks on a terminal. It needs `--receipts-v2`.

1. Make the call. It is refused, and the refusal prints `input_sha256`. The pack
   is not reached and its ledger does not change: `publish_status` says
   `not_started` for a new key, and any outcome already recorded for a used one.
2. Review the call that hash is for, then write and sign the statement.
3. Make the identical call. Any changed argument changes the hash. The media
   digests are arguments, so a changed file is refused by the pack.

- **One statement is one run.** It is used up even when the reply is
  `not_started`; to try again, sign a new statement (another `approval_id`). The
  `idempotency_key` can stay.
- The terminal's 2000-character limit does not apply.
- **Run Chaperone as a different user from the agent.** Under one shared user the
  agent can change the policy or run the server itself, and the signature
  protects nothing. Chaperone's user, not the agent's, holds the pack's
  credentials and ledger, and needs to read the media.
- The signing key must be one the agent cannot use.

This flow was run once with `youtube_upload`, a faked network and a throwaway
key, with agent and Chaperone as the same user: the separation above has not
been tested.

## As an agent skill

[SKILL.md](SKILL.md) tells Claude Code, Codex and Agy how to use this pack. For
Claude Code or Codex, link the whole folder, under its own name, into the
agent's skill folder (`~/.claude/skills/` or `~/.agents/skills/`):

```sh
ln -s /absolute/path/to/packs/chaperone-pack-social ~/.claude/skills/chaperone-pack-social
```

Agy did not list a linked folder, so copy it instead, and copy it again after an
update (`~/.gemini/config/skills/`):

```sh
mkdir -p ~/.gemini/config/skills
cp -R /absolute/path/to/packs/chaperone-pack-social ~/.gemini/config/skills/
```

On 25 December 2026, with the folders in a project's own `.claude/skills/` or
`.agents/skills/`, Claude Code 2.1.358 and Codex 0.167.1 listed the skill from a
link, and Agy 1.6.4 from a copy. The folders under your home were not tried.

On 29 December 2026, Claude Code 2.1.358 and Codex 0.167.1 each called
`publish_status` through this skill, from a project's skill folder, and got
`not_started` for a new key. Codex needed
`default_tools_approval_mode="approve"` for the server (see the main `README.md`).
No publishing tool was called, and Agy has made no call.

## Before live use

- **The shipped policy denies `x_post`, `linkedin_post`, `instagram_publish`
  and `bluesky_post`.** Set one to `confirm` to use it.
- For those four the destination is in what you approve: `author` and
  `user_id` must match the server's settings, X is asked whose the token is, and
  the Bluesky login must answer with the approved `did`.
  For YouTube every call names `channel_id`, and the token must be for it. That
  check reads the channel, which the upload scope alone does not allow: the
  refresh token needs `youtube.force-ssl` or `youtube.readonly` too. The check says whose the
  token is, not that each `video_id` or `playlist_id` belongs to that channel;
  that is left to YouTube.
- **That unposted uploads stay unposted is assumed,** for X, LinkedIn,
  Instagram and Bluesky. It has not been established from their documentation, and releasing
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
