// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The `assistants` store: per machine (kernel), the person's assistants reported by
// RoomListSnapshot.assistants, room_list_rows_changed deltas, and confirmed Assistants mutations.
import { assistantRowFromView, type AssistantView, type PersonAssistantRow } from "../assistants/assistants.js"
import type { PublicSnapshot } from "../inventory/public-snapshot.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { AssistantsResult } from "../requests/assistants.js"
import { kernelConnectivity, type KernelsState } from "./kernels-store.js"

export type AssistantsState = Readonly<Record<string, readonly AssistantView[]>>
export type AssistantDefaultClearedState = Readonly<Record<string, number>>

export const noAssistants: AssistantsState = {}
export const noAssistantDefaultCleared: AssistantDefaultClearedState = {}

export function applySnapshot(state: AssistantsState, kernelId: KernelId, snapshot: PublicSnapshot): AssistantsState {
  const next = Array.isArray(snapshot.assistants) ? snapshot.assistants : []
  const current = state[kernelId]
  if (current && current.length === 0 && next.length === 0) return state
  return { ...state, [kernelId]: next }
}

export function applyDefaultClearedSnapshot(
  state: AssistantDefaultClearedState,
  kernelId: KernelId,
  snapshot: PublicSnapshot,
): AssistantDefaultClearedState {
  const stamp = snapshot.assistant_default_cleared_at_ms
  if (typeof stamp === "number" && stamp > 0) {
    if (state[kernelId] === stamp) return state
    return { ...state, [kernelId]: stamp }
  }
  if (!(kernelId in state)) return state
  const { [kernelId]: _removed, ...rest } = state
  return rest
}

export function applyAssistantView(list: readonly AssistantView[], assistant: AssistantView): readonly AssistantView[] {
  let replaced = false
  const updated = list.map(entry => {
    if (entry.assistant_id === assistant.assistant_id) {
      replaced = true
      return assistant
    }
    if (assistant.is_default && entry.is_default) {
      return { ...entry, is_default: false }
    }
    return entry
  })
  return replaced ? updated : [...updated, assistant]
}

export function applyAssistantResultToList(
  list: readonly AssistantView[],
  result: AssistantsResult,
): readonly AssistantView[] {
  switch (result.kind) {
    case "listed":
      return [...result.assistants]
    case "created":
    case "ensured":
    case "updated":
      return applyAssistantView(list, result.assistant)
    case "default_cleared": {
      const base = result.assistant ? applyAssistantView(list, result.assistant) : list
      return base.map(entry =>
        entry.is_default && (entry.default_since_ms ?? 0) <= result.default_cleared_at_ms
          ? { ...entry, is_default: false, default_since_ms: null }
          : entry,
      )
    }
    case "deleted":
      return list.filter(entry => entry.assistant_id !== result.assistant_id)
  }
}

export function applyAssistantResult(
  state: AssistantsState,
  kernelId: KernelId,
  result: AssistantsResult,
): AssistantsState {
  return { ...state, [kernelId]: applyAssistantResultToList(state[kernelId] ?? [], result) }
}

export function applyDefaultClearedResult(
  state: AssistantDefaultClearedState,
  kernelId: KernelId,
  result: AssistantsResult,
): AssistantDefaultClearedState {
  const stamp = result.kind === "default_cleared"
    ? result.default_cleared_at_ms
    : result.kind === "listed"
      ? result.default_cleared_at_ms
      : undefined
  if (typeof stamp !== "number" || stamp <= 0) return state
  const next = Math.max(state[kernelId] ?? 0, stamp)
  if (state[kernelId] === next) return state
  return { ...state, [kernelId]: next }
}

export function forgetKernelAssistants(state: AssistantsState, kernelId: KernelId): AssistantsState {
  if (!(kernelId in state)) return state
  const { [kernelId]: _forgotten, ...rest } = state
  return rest
}

export function forgetKernelDefaultCleared(
  state: AssistantDefaultClearedState,
  kernelId: KernelId,
): AssistantDefaultClearedState {
  if (!(kernelId in state)) return state
  const { [kernelId]: _forgotten, ...rest } = state
  return rest
}

/** Flatten per-machine AssistantViews into unified PersonAssistantRows with live machine names and reachability. */
export function personAssistantRows(
  assistants: AssistantsState,
  kernels: KernelsState,
): readonly PersonAssistantRow[] {
  const rows: PersonAssistantRow[] = []
  const seen = new Set<string>()
  for (const kernelId of [...kernels.order, ...(Object.keys(assistants) as KernelId[])]) {
    if (seen.has(kernelId)) continue
    seen.add(kernelId)
    const list = assistants[kernelId]
    if (!list?.length) continue
    const item = kernels.byId[kernelId]
    const connectivity = item ? kernelConnectivity(item) : null
    const state = connectivity?.state ?? null
    const unreachable = state === "offline" || state === "unreachable" || state === "access-expired"
    for (const view of list) rows.push(assistantRowFromView(kernelId, view, { ...(item?.name ? { machineName: item.name } : {}), unreachable, connectivity }))
  }
  return rows
}

/**
 * True while the Assistants section still waits for at least one machine that can actually answer its first
 * assistants snapshot (`unknown`, `connecting`, or `connected`). Machines that are `offline`, `unreachable`,
 * `access-expired`, `needs-update`, or `reconnecting` never hold the section without count/empty copy.
 */
export function isAssistantsLoading(
  kernels: KernelsState,
  assistantsByKernel: Readonly<Record<string, unknown>>,
  rowCount: number,
): boolean {
  if (rowCount > 0) return false
  return kernels.order.some(id => {
    if (id in assistantsByKernel) return false
    const item = kernels.byId[id]
    const state = item ? kernelConnectivity(item).state : undefined
    return state === "unknown" || state === "connecting" || state === "connected"
  })
}
