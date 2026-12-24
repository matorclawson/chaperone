export interface InterventionCard {
  schema: "chaperone.intervention-card/v1";
  attempt_id: string;
  tool: string;
  summary: string;
  dry_run_diff?: string;
  risk_class: "low" | "medium" | "high";
  idempotency_key: string;
  expires_at: string;
  challenge: string;
  can_edit: boolean;
}

export interface ResultCard {
  schema: "chaperone.result-card/v1";
  attempt_id: string;
  receipt_sha256: string;
  outcome: "completed" | "tool-error" | "not-dispatched" | "uncertain";
  summary: string;
}

export interface Decision {
  attempt_id: string;
  challenge: string;
  decision: "approve-once" | "edit" | "deny";
}

export declare function renderIntervention(card: InterventionCard): string;
export declare function renderResult(card: ResultCard): string;
export declare function mountIntervention(
  element: Element,
  card: InterventionCard,
  onDecision: (decision: Decision) => unknown,
  options?: { now?: () => number },
): () => void;
