# Proposed Chaperone approval and result cards

[`approval-cards.schema.json`](approval-cards.schema.json) defines the payloads for `@chaperone/cards`, the runtime's terminal and loopback web adapters, and other hosts. Register the receipt schema by its declared ID when validating the cards. The existing zeocore cards remain available to their current consumers.

## Intervention

After a confirmation gate, the runtime prepares the summary and optional dry-run diff from the pending action. It may include a dry-run diff when the tool can produce one safely. Render the summary and diff as plain text. Keep raw arguments, credentials and bank data out of both. Display the risk class and expiry. Show Edit only when `can_edit` is true.

The server issues the opaque signed challenge and binds it to the attempt, authenticated actor and session, connector and account, normalized arguments, policy revision and expiry. A card host passes the attempt ID, challenge and requested decision back to the runtime over its authenticated decision channel. The runtime verifies the binding and expiry and consumes the decision atomically. The client never authorizes dispatch itself. Keep the challenge out of URLs, logs, persistent client storage and result cards.

Approve Once authorizes the unchanged action after validation and the durable intent acknowledgment. Deny closes the attempt. Edit starts the runtime's editing flow, supersedes the old request and requires a fresh intervention for the new normalized action. When the attempt expires or is denied, the host closes the intervention and shows the runtime's disposition.

## Result

After a result receipt is durable, the runtime emits a result card with that receipt's hash, attempt ID and matching outcome. The receipt's phase must be `result`; a gate or intent hash cannot bind a result card. The summary comes from the runtime and is rendered as plain text. An uncertain outcome should tell the operator the action requires reconciliation. If the runtime cannot commit a result receipt, the host shows a runtime error and keeps the attempt available for reconciliation.

## Fixtures

[`fixtures/cards.json`](fixtures/cards.json) contains two synthetic cases. The intervention corresponds to the confirmation gate for attempt 3 in [the receipt fixture](fixtures/interleaved.jsonl). Its challenge is a placeholder. The result corresponds to the completed receipt for attempt 2. They are independent examples of each payload.
