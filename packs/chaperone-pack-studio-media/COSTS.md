# What a call costs, and what can be known about it

Audit of 27 December 2026, for pairing this pack with spending budgets such as
[openpassword#190](https://github.com/rodriveracom/openpassword/pull/190). The
provider facts are from their documentation; no call was made.

## What the pack reports

A result is JSON from the pack. Where the provider says what a call used, it has
`"cost": {"unit": ..., "amount": ..., "basis": "reported"}`; otherwise there is
no `cost`, which means unknown, never zero. Receipts hold hashes of the call and
the result, and no amount.

| Tool | Provider charges by | `cost.unit` |
| --- | --- | --- |
| `recraft_image_to_image` | call: 40 API units as the pack sends it (`recraftv3`, one image) | `recraft_api_unit` |
| `recraft_vectorize`, `recraft_remove_background` | call: 10 API units | `recraft_api_unit` |
| `recraft_balance` | not listed as priced | none; the balance is `balance_units` |
| `elevenlabs_tts`, `elevenlabs_sound` | a `character-cost` response header, optional for sound | `elevenlabs_character_cost` |
| `nanobanana_image` | tokens, from `usage` | `gemini_token`: the total, with `input`, `output`, `thought` |
| `rime_tts`, `speechmatics_align` | not checked | none |

Recraft states $1 = 1,000 API units, so a unit is 1,000 microdollars. An amount
is not money: the other units need a price, and Gemini's input and output
tokens may be priced differently.

## Two traps for a budget

1. **Recraft calls both a charge and a balance `credits`.** The pack reports
   them as `cost` and `balance_units`. The file `recraft_balance` saves still
   says `{"credits": n}`: it is a balance.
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

## What a budget still has to do

- **Asking before sending** needs a ceiling before the call. The three Recraft
  image tools have a flat one, above. The others depend on the text, the model
  or the audio length, and stay unpriced until someone writes a bound for them.
- A call that ends `uncertain` returns no amount and may have been charged: hold
  the ceiling until the owner settles it.
- Receipts are unchanged. Their schema refuses extra fields, so an amount there
  would be a contract change; a budget keeps its own ledger.
