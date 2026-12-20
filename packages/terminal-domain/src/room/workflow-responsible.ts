// SPDX-License-Identifier: AGPL-3.0-only
// Who a workflow's runs need: the person, or one agent. The kernel owns the field; the web reads it from the Room's
// workflow summary and changes it only with `SetWorkflowResponsible`.
import { isRecord, text } from "../data/sanitize.js"

export type WorkflowResponsible =
  | { readonly kind: "person" }
  | { readonly kind: "agent"; readonly kernel_id: string; readonly room_id: string; readonly agent_id: string; readonly label: string }

/** What a person picks: the kernel fills in the label. */
export type ResponsibleTarget =
  | { readonly kind: "person" }
  | { readonly kind: "agent"; readonly kernel_id: string; readonly room_id: string; readonly agent_id: string }

/** The kernel set the responsible back to the person because the agent or its machine is gone for good. */
export interface ResponsibleNotice {
  readonly kind: "agent_gone" | "machine_gone"
  readonly label: string
}

/** The workflow's responsible; a workflow the kernel reports without one belongs to the person. */
export function readWorkflowResponsible(raw: unknown): WorkflowResponsible {
  if (!isRecord(raw) || raw.kind !== "agent") return { kind: "person" }
  const kernel_id = text(raw.kernel_id), room_id = text(raw.room_id), agent_id = text(raw.agent_id)
  return kernel_id && room_id && agent_id ? { kind: "agent", kernel_id, room_id, agent_id, label: text(raw.label) ?? "" } : { kind: "person" }
}

export function readResponsibleNotice(raw: unknown): ResponsibleNotice | null {
  if (!isRecord(raw) || (raw.kind !== "agent_gone" && raw.kind !== "machine_gone")) return null
  return { kind: raw.kind, label: text(raw.label) ?? "" }
}

export const responsibleTargetOf = (responsible: WorkflowResponsible): ResponsibleTarget =>
  responsible.kind === "person" ? responsible : { kind: "agent", kernel_id: responsible.kernel_id, room_id: responsible.room_id, agent_id: responsible.agent_id }

export const sameResponsible = (left: ResponsibleTarget, right: ResponsibleTarget): boolean =>
  left.kind === "person" ? right.kind === "person" : right.kind === "agent" && left.kernel_id === right.kernel_id && left.room_id === right.room_id && left.agent_id === right.agent_id
