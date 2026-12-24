# @chaperone/cards

Renders the two payloads of `contracts/chaperone-v2/CARDS.md`. Plain
JavaScript and CSS, no dependencies. Not published, and nothing in the runtime
emits these cards yet.

```js
import { mountIntervention, renderResult } from "@chaperone/cards";

const close = mountIntervention(element, card, async (decision) => {
  await sendOverYourAuthenticatedChannel(decision);
});
```

- A card that does not match the schema throws.
- All text is shown as plain text, with invisible and bidirectional characters
  written out.
- The challenge is held in memory and passed to your callback. It is never put
  into the page. Do not log or store it.
- One decision per card. An expired card takes none. The runtime must still
  verify the challenge, the expiry and single use: the client authorizes
  nothing.
