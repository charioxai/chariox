// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which machines speak the Row 1134 assistants protocol, and the wire shape of one assistant. The first load needs these (the
// inventory carries assistants); the requests and their answers (assistants.ts) load with the assistant actions.
import type { AssistantActivity, AssistantView } from "../assistants/assistants.js"
import { isRecord } from "../data/sanitize.js"

export const assistantsMinimumProtocolVersion = 1041
export const assistantsDefaultClearProtocolVersion = 1134

export function kernelSupportsAssistants(protocol: number | null | undefined): boolean {
  return typeof protocol === "number" && Number.isInteger(protocol) && protocol >= assistantsMinimumProtocolVersion
}

export function kernelSupportsAssistantDefaultClear(protocol: number | null | undefined): boolean {
  return typeof protocol === "number" && Number.isInteger(protocol) && protocol >= assistantsDefaultClearProtocolVersion
}

export function kernelEntrySupportsAssistants(
  kernel: { readonly connectivity: { readonly state: string; readonly protocol?: number | null } } | null | undefined,
): boolean {
  return kernel?.connectivity.state === "connected" && kernelSupportsAssistants(kernel.connectivity.protocol)
}

/** True when a kernel is connected on protocol >= 1041, or reconnecting with a remembered protocol >= 1041. */
export function kernelEntryMaySupportAssistants(
  kernel: {
    readonly connectivity: { readonly state: string; readonly protocol?: number | null }
    readonly lastProtocol?: number | null
  } | null | undefined,
): boolean {
  if (!kernel) return false
  if (kernel.connectivity.state === "connected") return kernelSupportsAssistants(kernel.connectivity.protocol)
  return kernelSupportsAssistants(kernel.connectivity.protocol ?? kernel.lastProtocol)
}

const isActivity = (value: unknown): value is AssistantActivity =>
  value === "idle" || value === "working" || value === "waiting"

export function isAssistantView(value: unknown): value is AssistantView {
  if (!isRecord(value)) return false
  if (typeof value.assistant_id !== "string" || typeof value.name !== "string" || typeof value.provider !== "string") return false
  if (typeof value.is_default !== "boolean" || typeof value.created_at_ms !== "number") return false
  if (!isRecord(value.thread) || typeof value.thread.session_id !== "string" || typeof value.thread.agent_id !== "string") return false
  if (value.activity !== undefined && value.activity !== null && !isActivity(value.activity)) return false
  return true
}
