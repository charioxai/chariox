// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1134 wire protocol for Chariox assistants (local protocol 1041, docs/ASSISTANTS.md; L20 shipped as 1040 without assistants).
// One request `Assistants { action, ... }` answered by `Assistants { result }`.
import type { AssistantView } from "../assistants/assistants.js"
import { isRecord } from "../data/sanitize.js"
import { isAssistantView } from "./assistants-support.js"

/** The composer's choices for an assistant; everything else is the machine's default. */
export interface AssistantChoices {
  readonly provider: string
  readonly model?: string
  readonly account_profile?: string
  readonly effort?: string
}

export type AssistantsRequest =
  | { readonly action: "list" }
  | ({ readonly action: "create"; readonly name?: string; readonly make_default?: boolean; readonly after_ms?: number } & AssistantChoices)
  | ({ readonly action: "ensure_default"; readonly after_ms?: number } & AssistantChoices)
  | { readonly action: "set_default"; readonly assistant_id: string; readonly after_ms?: number }
  | { readonly action: "clear_default"; readonly assistant_id?: string; readonly after_ms?: number; readonly sync_cleared_at_ms?: number }
  | { readonly action: "rename"; readonly assistant_id: string; readonly name: string }
  | { readonly action: "delete"; readonly assistant_id: string }

export type AssistantsResult =
  | { readonly kind: "listed"; readonly assistants: readonly AssistantView[]; readonly default_cleared_at_ms?: number | null }
  | { readonly kind: "created"; readonly assistant: AssistantView }
  | { readonly kind: "ensured"; readonly assistant: AssistantView; readonly created: boolean }
  | { readonly kind: "updated"; readonly assistant: AssistantView }
  | { readonly kind: "default_cleared"; readonly assistant?: AssistantView | null; readonly default_cleared_at_ms: number }
  | { readonly kind: "deleted"; readonly assistant_id: string }

export function assistantsRequest(action: AssistantsRequest): { readonly Assistants: AssistantsRequest } {
  return { Assistants: action }
}

/** Extracts and validates the `Assistants { result }` reply from a kernel response. */
export function readAssistantsResult(reply: Record<string, unknown>): AssistantsResult | null {
  const envelope = reply.Assistants
  if (!isRecord(envelope) || !isRecord(envelope.result)) return null
  const result = envelope.result
  switch (result.kind) {
    case "listed":
      if (!Array.isArray(result.assistants) || !result.assistants.every(isAssistantView)) return null
      return {
        kind: "listed",
        assistants: result.assistants,
        ...(typeof result.default_cleared_at_ms === "number" ? { default_cleared_at_ms: result.default_cleared_at_ms } : {}),
      }
    case "created":
      if (!isAssistantView(result.assistant)) return null
      return { kind: "created", assistant: result.assistant }
    case "ensured":
      if (!isAssistantView(result.assistant) || typeof result.created !== "boolean") return null
      return { kind: "ensured", assistant: result.assistant, created: result.created }
    case "updated":
      if (!isAssistantView(result.assistant)) return null
      return { kind: "updated", assistant: result.assistant }
    case "default_cleared":
      if (typeof result.default_cleared_at_ms !== "number") return null
      if (result.assistant !== undefined && result.assistant !== null && !isAssistantView(result.assistant)) return null
      return {
        kind: "default_cleared",
        ...(isAssistantView(result.assistant) ? { assistant: result.assistant } : {}),
        default_cleared_at_ms: result.default_cleared_at_ms,
      }
    case "deleted":
      if (typeof result.assistant_id !== "string") return null
      return { kind: "deleted", assistant_id: result.assistant_id }
    default:
      return null
  }
}
