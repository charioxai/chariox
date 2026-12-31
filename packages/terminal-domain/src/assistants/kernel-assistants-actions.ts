// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy action RPCs for the kernel-backed AssistantsController (Row 1134, protocol 1041).
import { kernelConnectivity } from "../navigator/kernels-store.js"
import type { Navigator } from "../navigator/navigator.js"
import type { KernelId } from "../platform/kernel-link.js"
import { assistantsRequest, readAssistantsResult, type AssistantChoices } from "../requests/assistants.js"
import { kernelEntrySupportsAssistants, kernelSupportsAssistantDefaultClear } from "../requests/assistants-support.js"
import {
  assistantKey, assistantRowFromView, defaultAssistantOf, highestDefaultDecisionMs,
  type AssistantCreateOptions, type AssistantEnsureDefaultResult, type PersonAssistantRow,
} from "./assistants.js"

export type KernelAssistantsNavigator = Pick<Navigator, "assistants" | "kernels" | "requestKernel" | "applyAssistantResult" | "onClose"> & {
  readonly rooms?: Navigator["rooms"]
  readonly assistantDefaultCleared?: Navigator["assistantDefaultCleared"]
}

function kernelProtocol(navigator: KernelAssistantsNavigator, kernelId: KernelId): number | null {
  const kernel = navigator.kernels.get().byId[kernelId]
  return (kernel?.connectivity.state === "connected" ? kernel.connectivity.protocol : null) ?? kernel?.lastProtocol ?? null
}

function afterField(
  navigator: KernelAssistantsNavigator,
  kernelId: KernelId,
  currentRows: readonly PersonAssistantRow[],
  heldFloorMs = 0,
): { readonly after_ms?: number } {
  if (!kernelSupportsAssistantDefaultClear(kernelProtocol(navigator, kernelId))) return {}
  const highest = Math.max(
    highestDefaultDecisionMs(currentRows, navigator.assistantDefaultCleared?.get()),
    heldFloorMs,
  )
  return highest > 0 ? { after_ms: highest } : {}
}

function requireAssistantsSupport(navigator: KernelAssistantsNavigator, kernelId: KernelId): void {
  const kernel = navigator.kernels.get().byId[kernelId]
  if (!kernel) throw new Error("Connect a machine before using assistants.")
  if (kernel.connectivity.state === "connected" && !kernelEntrySupportsAssistants(kernel)) {
    throw new Error("Update this machine to use assistants.")
  }
}

function choicesFromOptions(options: {
  readonly provider?: string
  readonly model?: string
  readonly accountProfile?: string | null
  readonly effort?: string | null
}): AssistantChoices {
  const provider = options.provider?.trim() || "claude"
  const model = options.model?.trim()
  const accountProfile = options.accountProfile?.trim()
  const effort = options.effort?.trim()
  return {
    provider,
    ...(model && model !== "default" ? { model } : {}),
    ...(accountProfile ? { account_profile: accountProfile } : {}),
    ...(effort && effort !== "default" ? { effort } : {}),
  }
}

function parseAssistantKey(key: string): { readonly kernelId: KernelId; readonly assistantId: string } | null {
  const slash = key.indexOf("/")
  if (slash <= 0 || slash === key.length - 1) return null
  return { kernelId: key.slice(0, slash) as KernelId, assistantId: key.slice(slash + 1) }
}

function mapView(
  navigator: KernelAssistantsNavigator,
  kernelId: KernelId,
  view: Parameters<typeof assistantRowFromView>[1],
  fallbackName?: string,
): PersonAssistantRow {
  const item = navigator.kernels.get().byId[kernelId]
  const machineName = item?.name ?? fallbackName
  const connectivity = item ? kernelConnectivity(item) : null
  return assistantRowFromView(kernelId, view, { ...(machineName ? { machineName } : {}), connectivity })
}

export async function createKernelAssistant(
  navigator: KernelAssistantsNavigator,
  options: AssistantCreateOptions,
  currentRows: readonly PersonAssistantRow[] = [],
  heldFloorMs = 0,
): Promise<PersonAssistantRow> {
  requireAssistantsSupport(navigator, options.kernelId)
  const reply = await navigator.requestKernel(options.kernelId, assistantsRequest({
    action: "create",
    ...(options.name?.trim() ? { name: options.name.trim() } : {}),
    ...choicesFromOptions(options),
    ...(options.makeDefault !== undefined ? { make_default: options.makeDefault } : {}),
    ...(options.makeDefault ? afterField(navigator, options.kernelId, currentRows, heldFloorMs) : {}),
  }))
  const result = readAssistantsResult(reply)
  if (result?.kind !== "created") {
    throw new Error("The machine did not return the created assistant. Try again.")
  }
  navigator.applyAssistantResult(options.kernelId, result)
  return mapView(navigator, options.kernelId, result.assistant, options.machineName)
}

export async function ensureDefaultKernelAssistant(
  navigator: KernelAssistantsNavigator,
  currentRows: readonly PersonAssistantRow[],
  options: Omit<AssistantCreateOptions, "name" | "makeDefault">,
  heldFloorMs = 0,
): Promise<AssistantEnsureDefaultResult> {
  // Row 1135: the default of the machine asked, never another machine's newer default.
  const existing = defaultAssistantOf(currentRows.filter(row => row.kernel_id === options.kernelId))
  if (existing) return { assistant: existing, created: false }
  requireAssistantsSupport(navigator, options.kernelId)
  const reply = await navigator.requestKernel(options.kernelId, assistantsRequest({
    action: "ensure_default",
    ...choicesFromOptions(options),
    ...afterField(navigator, options.kernelId, currentRows, heldFloorMs),
  }))
  const result = readAssistantsResult(reply)
  if (result?.kind !== "ensured") {
    throw new Error("The machine did not return a default assistant. Try again.")
  }
  navigator.applyAssistantResult(options.kernelId, result)
  return { assistant: mapView(navigator, options.kernelId, result.assistant, options.machineName), created: result.created }
}

export async function setDefaultKernelAssistant(
  navigator: KernelAssistantsNavigator,
  key: string,
  currentRows: readonly PersonAssistantRow[] = [],
  heldFloorMs = 0,
): Promise<void> {
  const parsed = parseAssistantKey(key)
  if (!parsed) return
  requireAssistantsSupport(navigator, parsed.kernelId)
  const reply = await navigator.requestKernel(parsed.kernelId, assistantsRequest({
    action: "set_default",
    assistant_id: parsed.assistantId,
    ...afterField(navigator, parsed.kernelId, currentRows, heldFloorMs),
  }))
  const result = readAssistantsResult(reply)
  if (result?.kind !== "updated") {
    throw new Error("The machine did not update the default assistant. Try again.")
  }
  navigator.applyAssistantResult(parsed.kernelId, result)
}

export async function clearDefaultKernelAssistant(
  navigator: KernelAssistantsNavigator,
  currentRows: readonly PersonAssistantRow[],
  key: string,
  heldFloorMs = 0,
): Promise<void> {
  const parsed = parseAssistantKey(key)
  if (!parsed) return
  const winner = defaultAssistantOf(currentRows)
  const clearingWinner = winner !== null && assistantKey(winner) === key
  requireAssistantsSupport(navigator, parsed.kernelId)
  const reply = await navigator.requestKernel(parsed.kernelId, assistantsRequest({
    action: "clear_default",
    assistant_id: parsed.assistantId,
    ...afterField(navigator, parsed.kernelId, currentRows, heldFloorMs),
  }))
  const result = readAssistantsResult(reply)
  if (result?.kind !== "default_cleared" && result?.kind !== "updated") {
    throw new Error("The machine did not clear the default assistant. Try again.")
  }
  navigator.applyAssistantResult(parsed.kernelId, result)
  const durableClearedAt = result.kind === "default_cleared" ? result.default_cleared_at_ms : null
  // Row 2739: when clearing the person's active default, also propagate to other connected machines directly
  // (client -> kernel, no cross-kernel dependency). On >= 1134, West's durable `default_cleared_at_ms` already
  // suppresses older defaults even if another machine is offline or temporarily drops; on < 1134, surface a
  // failed stale clear because West cannot record a durable clear timestamp.
  if (clearingWinner) {
    const kernels = navigator.kernels.get()
    if (durableClearedAt !== null) {
      for (const otherId of kernels.order) {
        if (otherId === parsed.kernelId) continue
        const entry = kernels.byId[otherId]
        if (!entry || entry.connectivity.state !== "connected" || !kernelEntrySupportsAssistants(entry)) continue
        try {
          if (kernelSupportsAssistantDefaultClear(entry.connectivity.protocol)) {
            const otherReply = await navigator.requestKernel(otherId, assistantsRequest({
              action: "clear_default",
              sync_cleared_at_ms: durableClearedAt,
            }))
            const otherResult = readAssistantsResult(otherReply)
            if (otherResult?.kind === "default_cleared") navigator.applyAssistantResult(otherId, otherResult)
          } else {
            const stale = currentRows.find(row => row.kernel_id === otherId && row.is_default && assistantKey(row) !== key)
            if (!stale) continue
            const otherReply = await navigator.requestKernel(otherId, assistantsRequest({
              action: "clear_default",
              assistant_id: stale.id,
            }))
            const otherResult = readAssistantsResult(otherReply)
            if (otherResult?.kind === "updated" || otherResult?.kind === "default_cleared") {
              navigator.applyAssistantResult(otherId, otherResult)
            }
          }
        } catch {
          // Best-effort when West holds a durable clear timestamp; controller retries on reconnect.
        }
      }
      return
    }
    const staleOthers = currentRows.filter(row => row.is_default && assistantKey(row) !== key && !row.unreachable)
    const failedMachines: string[] = []
    for (const stale of staleOthers) {
      const entry = kernels.byId[stale.kernel_id]
      if (!entry || entry.connectivity.state !== "connected" || !kernelEntrySupportsAssistants(entry)) continue
      const label = entry.name || stale.machine || stale.kernel_id
      try {
        const otherReply = await navigator.requestKernel(stale.kernel_id, assistantsRequest({
          action: "clear_default",
          assistant_id: stale.id,
        }))
        const otherResult = readAssistantsResult(otherReply)
        if (otherResult?.kind === "updated" || otherResult?.kind === "default_cleared") {
          navigator.applyAssistantResult(stale.kernel_id, otherResult)
        } else {
          failedMachines.push(label)
        }
      } catch {
        failedMachines.push(label)
      }
    }
    if (failedMachines.length > 0) {
      throw new Error(
        `Cleared this machine's default, but could not clear an older default on ${failedMachines.join(", ")}. Try again.`,
      )
    }
  }
}

export async function syncClearedDefaultToKernel(
  navigator: KernelAssistantsNavigator,
  kernelId: KernelId,
  clearedAtMs: number,
  legacyAssistantId?: string,
): Promise<boolean> {
  const entry = navigator.kernels.get().byId[kernelId]
  if (!entry || entry.connectivity.state !== "connected" || !kernelEntrySupportsAssistants(entry)) return false
  const request = kernelSupportsAssistantDefaultClear(entry.connectivity.protocol)
    ? assistantsRequest({ action: "clear_default", sync_cleared_at_ms: clearedAtMs })
    : legacyAssistantId
      ? assistantsRequest({ action: "clear_default", assistant_id: legacyAssistantId })
      : null
  if (!request) return false
  const reply = await navigator.requestKernel(kernelId, request)
  const result = readAssistantsResult(reply)
  if (result?.kind === "default_cleared" || result?.kind === "updated") {
    navigator.applyAssistantResult(kernelId, result)
    return true
  }
  return false
}

export async function renameKernelAssistant(navigator: KernelAssistantsNavigator, key: string, name: string): Promise<void> {
  const trimmed = name.trim()
  const parsed = parseAssistantKey(key)
  if (!trimmed || !parsed) return
  requireAssistantsSupport(navigator, parsed.kernelId)
  const reply = await navigator.requestKernel(parsed.kernelId, assistantsRequest({
    action: "rename",
    assistant_id: parsed.assistantId,
    name: trimmed,
  }))
  const result = readAssistantsResult(reply)
  if (result?.kind !== "updated") {
    throw new Error("The machine did not rename the assistant. Try again.")
  }
  navigator.applyAssistantResult(parsed.kernelId, result)
}

export async function removeKernelAssistant(navigator: KernelAssistantsNavigator, key: string): Promise<void> {
  const parsed = parseAssistantKey(key)
  if (!parsed) return
  requireAssistantsSupport(navigator, parsed.kernelId)
  const reply = await navigator.requestKernel(parsed.kernelId, assistantsRequest({
    action: "delete",
    assistant_id: parsed.assistantId,
  }))
  const result = readAssistantsResult(reply)
  if (result?.kind !== "deleted") {
    throw new Error("The machine did not delete the assistant. Try again.")
  }
  navigator.applyAssistantResult(parsed.kernelId, result)
}
