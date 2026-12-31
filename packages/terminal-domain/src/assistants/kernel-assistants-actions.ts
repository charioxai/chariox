// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy action RPCs for the kernel-backed AssistantsController (Row 1134, protocol 1041).
import { kernelConnectivity } from "../navigator/kernels-store.js"
import type { Navigator } from "../navigator/navigator.js"
import type { KernelId } from "../platform/kernel-link.js"
import { assistantsRequest, readAssistantsResult, type AssistantChoices } from "../requests/assistants.js"
import { kernelEntrySupportsAssistants } from "../requests/assistants-support.js"
import {
  assistantRowFromView, defaultAssistantOf,
  type AssistantCreateOptions, type AssistantEnsureDefaultResult, type PersonAssistantRow,
} from "./assistants.js"

export type KernelAssistantsNavigator = Pick<Navigator, "assistants" | "kernels" | "requestKernel" | "applyAssistantResult" | "onClose">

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
): Promise<PersonAssistantRow> {
  requireAssistantsSupport(navigator, options.kernelId)
  const reply = await navigator.requestKernel(options.kernelId, assistantsRequest({
    action: "create",
    ...(options.name?.trim() ? { name: options.name.trim() } : {}),
    ...choicesFromOptions(options),
    ...(options.makeDefault !== undefined ? { make_default: options.makeDefault } : {}),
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
): Promise<AssistantEnsureDefaultResult> {
  // Row 1135: the default of the machine asked, never another machine's newer default.
  const existing = defaultAssistantOf(currentRows.filter(row => row.kernel_id === options.kernelId))
  if (existing) return { assistant: existing, created: false }
  requireAssistantsSupport(navigator, options.kernelId)
  const reply = await navigator.requestKernel(options.kernelId, assistantsRequest({
    action: "ensure_default",
    ...choicesFromOptions(options),
  }))
  const result = readAssistantsResult(reply)
  if (result?.kind !== "ensured") {
    throw new Error("The machine did not return a default assistant. Try again.")
  }
  navigator.applyAssistantResult(options.kernelId, result)
  return { assistant: mapView(navigator, options.kernelId, result.assistant, options.machineName), created: result.created }
}

export async function setDefaultKernelAssistant(navigator: KernelAssistantsNavigator, key: string): Promise<void> {
  const parsed = parseAssistantKey(key)
  if (!parsed) return
  requireAssistantsSupport(navigator, parsed.kernelId)
  const reply = await navigator.requestKernel(parsed.kernelId, assistantsRequest({
    action: "set_default",
    assistant_id: parsed.assistantId,
  }))
  const result = readAssistantsResult(reply)
  if (result?.kind !== "updated") {
    throw new Error("The machine did not update the default assistant. Try again.")
  }
  navigator.applyAssistantResult(parsed.kernelId, result)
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
