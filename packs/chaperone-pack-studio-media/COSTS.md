# What a call costs, and what can be known about it

Audit of 27 December 2026, for pairing this pack with spending budgets such as
[openpassword#190](https://github.com/rodriveracom/openpassword/pull/190). The
provider facts are from their documentation; no call was made.

## What the pack reports today

A result is JSON from the pack. Receipts hold hashes of the call and the result,
and no amount.

| Tool | Provider charges by | Reported in the result |
| --- | --- | --- |
| `recraft_image_to_image` | call: 40 API units as the pack sends it (`recraftv3`, one image) | `credits`, the units charged |
| `recraft_vectorize`, `recraft_remove_background` | call: 10 API units | `credits`, the units charged |
| `recraft_balance` | not listed as priced | `credits`, **the balance left** |
| `elevenlabs_tts` | characters; a `character-cost` response header | nothing: headers are dropped |
| `elevenlabs_sound` | length of the audio; an optional `character-cost` response header | nothing: headers are dropped |
| `nanobanana_image` | tokens; the response has `usage` | nothing |
| `rime_tts`, `speechmatics_align` | not checked | nothing |

Recraft states $1 = 1,000 API units, so a unit is 1,000 microdollars.

## Two traps for a budget

1. **`credits` means two things.** Read as a cost, the balance from
   `recraft_balance` would be charged as if it had been spent.
2. **Recraft API units are not its subscription credits.** #190 prices Recraft's
   own MCP server in subscription credits, at 15,000 microdollars by default.
   This pack calls the REST API. That rate on these numbers would count fifteen
   times too much.

## What openpassword#190 would do with this pack

Nothing, as the pack runs today: it is a local stdio server that sends provider
requests itself, so its calls never enter #190's pricing or approval. #190's
table is keyed by the host of a connected service (`mcp.recraft.ai`) and that
server's tool names (`vectorize_image`, `remove_background`). If these tools
were routed through a connected service, no name would match a rule, so by
#190's rules each call would have no price: it would ask the owner and count as
unknown.

## Proposed

1. **In results**, one field with its unit, only where the provider says it:
   `"cost": {"unit": "recraft_api_unit", "amount": 10, "basis": "reported"}`.
   For ElevenLabs the unit would be its `character-cost`, for Gemini the token
   counts. Where nothing is said, a missing header included, leave `cost` out:
   unknown, never zero.
2. **Rename the balance** in the result of `recraft_balance` to
   `balance_units`. The saved file can keep `{"credits": n}`.
3. **For asking before sending**, a budget needs a ceiling before the call. The
   three Recraft image tools have a flat one, above. The others depend on the
   text, the model or the audio length, and should stay unpriced until someone
   writes a bound for them.
4. **Leave receipts as they are.** Their schema refuses extra fields, so an
   amount there is a contract change. A budget keeps its own ledger.
5. A call that ends `uncertain` may have been charged and returns no amount:
   hold the ceiling until the owner settles it.
