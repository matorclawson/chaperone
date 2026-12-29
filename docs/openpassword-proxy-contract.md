# What the packs need from an OpenPassword API proxy

A proposal. OpenPassword has no such proxy yet, and nothing here is built on
either side. It is written from what the packs send today, so that each pack can
move off its raw keys by changing addresses, not by rewriting its requests.

## The shape

A pack gets, for each upstream, a base address and one proxy key, in place of
the provider's key:

```
<UPSTREAM>_BASE_URL=http://127.0.0.1:PORT/<connection>
OPENPASSWORD_PROXY_KEY=...
```

`openpassword host proxy` is the model: it listens on loopback, adds the grant's
token and host proof, and keeps both out of the pack.

The pack sends the request it would have sent to the provider, with the
provider's origin replaced by the base address:

```
POST <base>/v1/text-to-speech/{voice}?output_format=...
Authorization: Bearer <proxy key>
Content-Type: application/json
```

One header carries the proxy key for every upstream. The proxy removes it and
adds the credential the provider expects (`xi-api-key`, `x-goog-api-key`,
`Authorization: Bearer` or `OAuth`). A pack never names the credential header.

## Requirements

1. **Same request.** Method, path, query, body bytes and the caller's other
   headers arrive unchanged. Bodies may be JSON, multipart, form or raw binary.
2. **Same response.** Status and body bytes unchanged, with `Content-Length` or
   chunked framing: a pack rejects an answer whose end it cannot tell. These
   headers must come back: `character-cost`, `x-restli-id`, `ETag`, `Location`.
3. **Sent or not sent.** An answer the proxy makes itself (refused, expired,
   over a cap, cannot connect) carries `OpenPassword-Outcome: not-sent`. If the
   request may have reached the provider and no answer came back, it says
   `unknown`. A pack must not report a post or a charge as not made when it may
   have been.
4. **No retries, no redirects.** The proxy sends a request once. It does not
   follow a redirect with the credential attached.
5. **Sizes and times.** Request bodies are streamed. See the table for sizes. A
   request may take 300 seconds.
6. **Standing permission.** The owner can let a grant use listed methods and
   paths without approving each request, within rate and spend caps. Chaperone
   already asks before a call where its policy says `confirm`. An approval for
   each request would stop polling and multi-part uploads.
7. **Revocation.** Revoking the grant stops the next request.
8. **One grant for one account.** A social server serves one account, and each
   account has its own connection.

## Returned upload addresses

YouTube, LinkedIn and Instagram answer one request with the full address for the
next. A changed base address does not catch that, so the pack sends the follow-up
through the proxy and names the address:

```
PUT <base>/_target
OpenPassword-Target: https://www.googleapis.com/upload/youtube/v3/videos?upload_id=...
OpenPassword-Credential: attach
Authorization: Bearer <proxy key>
```

The method, body and other headers are those of the follow-up. For each
connection the owner lists the hosts and path prefixes a target may have, and
whether the credential may go there. The proxy sends nothing to any other
address. `OpenPassword-Credential: none` leaves the credential off, as the pack
does today for LinkedIn's video parts; `attach` adds it only where the
connection allows. The proxy removes its own headers before sending.

## Upstreams

Sizes are the largest one request a pack sends today. Where a file is sent as
multipart, the body is the file and a frame of fields and boundaries; a cap on
body size has to allow 1 MiB more than the file.

### Studio media

| Connection | Origin | Requests | Largest body |
| --- | --- | --- | --- |
| ElevenLabs | `api.elevenlabs.io` | `POST /v1/text-to-speech/{voice}`, `POST /v1/sound-generation` | small JSON |
| Rime | `users-east.rime.ai` | `POST /v1/rime-tts` | small JSON |
| Speechmatics | `asr.api.speechmatics.com` | `POST /v2/jobs`, `GET /v2/jobs/{id}`, `GET /v2/jobs/{id}/transcript` | 64 MiB file and frame |
| Recraft | `external.api.recraft.ai` | `POST /v1/images/{imageToImage,vectorize,removeBackground}`, `GET /v1/users/me` | 64 MiB file and frame |
| Gemini | `generativelanguage.googleapis.com` | `POST /v1beta/interactions` | 86 MiB (a 64 MiB image in base64) |

Answers are up to 128 MiB. Recraft then returns a link on `recraft.ai`, which
the pack fetches directly with no credential.

### Social

| Connection | Origin | Requests | Largest body |
| --- | --- | --- | --- |
| YouTube | `www.googleapis.com` | `GET /youtube/v3/channels`, `GET`, `PUT /youtube/v3/videos`, `POST /youtube/v3/playlistItems`, `POST /upload/youtube/v3/{videos,thumbnails/set,captions}`, `PUT` to the upload session in `Location` | the whole video |
| X | `api.x.com` | `GET /2/users/me`, `POST /2/tweets`, `POST /2/media/upload/{initialize,{id}/append,{id}/finalize}`, `GET /2/media/upload` | 4 MiB and its multipart frame |
| LinkedIn | `api.linkedin.com` | `POST /rest/{images,videos}`, `GET /rest/videos/{urn}`, `POST /rest/posts`, and upload addresses LinkedIn returns on `*.linkedin.com` | 20 MiB image; video parts as LinkedIn sizes them |
| Instagram | `graph.facebook.com`, `rupload.facebook.com` | `POST /v27.0/{user}/media`, `POST /v27.0/{user}/media_publish`, `GET /v27.0/{id}`, one upload to the returned address | 1 GiB |
| Bluesky | `bsky.social` | `POST /xrpc/com.atproto.repo.{uploadBlob,createRecord}` | 2,000,000 bytes |

Two sign-ins a plain header swap does not cover:

- **YouTube.** The pack now trades a client secret and refresh token for an
  access token itself. The proxy would hold all three and add the access token,
  and the pack would skip the trade.
- **Bluesky.** The pack sends an app password in the body of `createSession`. The
  proxy would have to hold the session and add its token.

The receipt sink for Dostoevsky posts to a server its operator names, often on
loopback, with `DOSTOEVSKY_TOKEN`. It needs the same treatment for an origin the
owner lists.

## What changes in the packs

Each fixed origin becomes a base address with today's value as its default. With
a base address set, the pack reads the proxy key, needs no provider key and no
Keychain item, and reads `OpenPassword-Outcome`. A base address is accepted only
if it is `https`, or `http` on loopback.

## What a first version is expected to leave out

OpenPassword's maintainer said on 29 December 2026 that the proxy is not built
and that its first version will not take large or streamed bodies, follow
returned upload addresses on other hosts, make sign-in exchanges, cap spend in a
provider's units, reach loopback or plain-http upstreams, or sign requests. No
size limit is set yet. Passing other request headers, returning the response
headers above, the outcome marker, a 300 second limit and one process for
several connections are not settled.

That leaves ElevenLabs and Rime, and likely text posts to X and LinkedIn, as the
first that could move. Uploads stay on their current path.

## Open questions

- Can one loopback process serve several connections, or one for each?
- Do spend caps need the proxy to understand each provider's units?
- Should the proxy stream a 1 GiB body, or is there a lower limit a pack should
  refuse early?
