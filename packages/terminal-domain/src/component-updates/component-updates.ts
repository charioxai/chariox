// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Software Update (row 989): each kernel reports the installs of Claude, Codex, OpenCode, Antigravity and Chariox itself on its machine,
// the release it found for each and where an update of it stands. Several kernels on one machine can share one install, so every client
// merges the kernels' reports into one line per install. Local protocol 1040 brings `ListComponentUpdates`, `ApplyComponentUpdate` and
// `component_updates_changed`; a kernel below it is not asked.
import { mergeValue } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { isRecord, text } from "../data/sanitize.js"
import { providerFamilyName, registeredProviders } from "../launch/provider-catalog.js"
import type { KernelEventRecord, KernelId } from "../platform/kernel-link.js"
import { variantPayload } from "../platform/kernel-response.js"

export const componentUpdatesMinimumProtocolVersion = 1040

export function supportsComponentUpdates(protocol: number | null | undefined): boolean {
  return typeof protocol === "number" && protocol >= componentUpdatesMinimumProtocolVersion
}

export type ComponentId = string

export function componentName(id: ComponentId): string {
  return id === "chariox" ? "Chariox" : providerFamilyName(id)
}

// A push or a restored list can arrive before the first catalog. Keep it until we know the provider names.
export function knownComponent(id: ComponentId): boolean {
  const providers = registeredProviders()
  return id === "chariox" || !providers.length || providers.some(provider => provider.id === id)
}


/**
 * `current`: nothing to do (a skipped release reads as current). `available`: the kernel can install the newer release. `manual`: the
 * person updates it, with the command when there is one. `applying`: the kernel is installing it. `failed`: the last install did not finish.
 */
export type ComponentUpdateStatus = "current" | "available" | "manual" | "applying" | "failed"
const statuses: readonly string[] = ["current", "available", "manual", "applying", "failed"]

/** One install on one machine as one kernel reports it. */
export interface ComponentUpdateEntry {
  /** Opaque: the same install reads the same on every kernel that serves it. */
  readonly installId: string
  readonly machineId: string
  readonly componentId: ComponentId
  readonly servingKernelIds: readonly KernelId[]
  readonly installedVersion: string | null
  readonly availableVersion: string | null
  readonly status: ComponentUpdateStatus
  readonly manualInstruction: string | null
  /** Why the last install did not finish, in plain words for the person. */
  readonly failure: string | null
  /** Moves with every change of the install; of two reports of it, the higher is newer. */
  readonly revision: number
}

const count = (value: unknown): number | null => typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null
const optionalText = (value: unknown): string | null | undefined => value === null ? null : text(value) ?? undefined

/** An entry as the kernel sends it (snake_case) or as this client remembered it (camelCase); null when it is not one. */
function readEntry(value: unknown): ComponentUpdateEntry | null {
  if (!isRecord(value)) return null
  const pick = (snake: string, camel: string) => snake in value ? value[snake] : value[camel]
  const installId = text(pick("install_id", "installId")), machineId = text(pick("machine_id", "machineId")), componentId = text(pick("component_id", "componentId"))
  const serving = pick("serving_kernel_ids", "servingKernelIds"), status = value.status
  const installedVersion = optionalText(pick("installed_version", "installedVersion")), availableVersion = optionalText(pick("available_version", "availableVersion"))
  const manualInstruction = optionalText(pick("manual_instruction", "manualInstruction")), failure = optionalText(value.failure), revision = count(value.revision)
  if (!installId || !machineId || !componentId || !knownComponent(componentId) || !Array.isArray(serving) || !serving.every(id => text(id))
    || !statuses.includes(String(status)) || installedVersion === undefined || availableVersion === undefined || manualInstruction === undefined
    || failure === undefined || revision === null) return null
  return {
    installId, machineId, componentId, servingKernelIds: serving as KernelId[], installedVersion, availableVersion,
    status: status as ComponentUpdateStatus, manualInstruction, failure, revision,
  }
}

const readEntries = (entries: unknown): readonly ComponentUpdateEntry[] | null => Array.isArray(entries)
  ? entries.flatMap(entry => { const read = readEntry(entry); return read ? [read] : [] }) : null

export function listComponentUpdatesRequest(checkNow: boolean) {
  return { ListComponentUpdates: { check_now: checkNow } }
}

export function applyComponentUpdateRequest(installId: string, expectedAvailableVersion: string) {
  return { ApplyComponentUpdate: { install_id: installId, expected_available_version: expectedAvailableVersion } }
}

/** The entries of a `ComponentUpdates` answer; null when the answer is not one. */
export function readComponentUpdates(answer: Record<string, unknown>): readonly ComponentUpdateEntry[] | null {
  return readEntries(variantPayload<{ entries?: unknown }>(answer, "ComponentUpdates")?.entries)
}

/** The entries of a `component_updates_changed` event; null for any other event. */
export function readComponentUpdatesChanged(event: KernelEventRecord): readonly ComponentUpdateEntry[] | null {
  return event.event === "component_updates_changed" ? readEntries((event as { readonly entries?: unknown }).entries) : null
}

/**
 * Rewords internal runtime terminology and binary paths in a machine's update failure while preserving
 * the version, stage, and actionable reason (such as disk space or restart refusal).
 */
export function componentUpdateFailureText(failure: string | null): string {
  const trimmed = failure?.trim() ?? ""
  if (!trimmed) return "The update did not finish."
  return trimmed
    .replace(/`[^`]*\bchariox-kernel\b[^`]*`/gi, "the update file")
    .replace(/(?:\S*[/\\])?chariox-kernel\b/gi, "the update file")
    .replace(/\bChariox kernels?\b/gi, "Chariox")
    .replace(/\bkernels?\b/gi, "machine software")
}

/** Each kernel's last list, remembered so a new page shows the count on Settings before its kernels answer; the kernels confirm it once they do. */
export const componentUpdatesResource = defineResource<readonly ComponentUpdateEntry[], undefined>({
  name: "component_updates", scope: "kernel", params: noParams, cache: "persist", maxBytes: 64 * 1024, schema: 1, revision: "kernel-request", feed: null,
  owners: ["sidebar", "settings"],
  sanitize: value => readEntries(value) ?? undefined,
  merge: mergeValue,
})
