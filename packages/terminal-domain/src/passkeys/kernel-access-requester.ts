// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { providerFamilyId, providerFamilyName } from "../launch/provider-catalog.js"

const PROVIDER_HARNESS_ID = /^[a-z][a-z0-9_-]{0,63}$/

/** Protocol 470: identity established by the kernel from the local OS. */
export type KernelAccessRequester = {
  readonly executable: string
  readonly pid: number
  readonly process_start_id: string
  readonly process_exec_version: number
  readonly provider_harness?: string | null
}

export function kernelAccessRequester(value: unknown): KernelAccessRequester | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined
  const v = value as Record<string, unknown>
  const uint32 = (n: unknown): n is number => typeof n === "number" && Number.isInteger(n) && n >= 0 && n <= 0xffff_ffff
  if (typeof v.executable !== "string" || !v.executable.trim() || !uint32(v.pid) || v.pid === 0
    || typeof v.process_start_id !== "string" || !/^\d+$/.test(v.process_start_id)
    || !uint32(v.process_exec_version)
    || (v.provider_harness != null && (typeof v.provider_harness !== "string" || !PROVIDER_HARNESS_ID.test(v.provider_harness)))) return undefined
  return { executable: v.executable, pid: v.pid, process_start_id: v.process_start_id,
    process_exec_version: v.process_exec_version,
    ...(v.provider_harness != null ? {provider_harness: v.provider_harness} : {}) }
}

/** Display label for a requester's provider harness from the kernel provider registry, or the fallback when absent. */
export function kernelAccessRequesterHarnessLabel(providerHarness: string | null | undefined, fallback = "External program"): string {
  const id = providerHarness?.trim()
  if (!id) return fallback
  if (providerFamilyId(id) !== null) return providerFamilyName(id)
  return id.split(/[-_]+/).filter(Boolean).map(word => `${word[0]!.toUpperCase()}${word.slice(1)}`).join(" ")
}

/** Quote the whole executable and make control/bidi characters visible. React
 * then escapes the resulting text; executable names never supply UI labels. */
export function kernelAccessRequesterLabels(requester: KernelAccessRequester): readonly string[] {
  const harness = kernelAccessRequesterHarnessLabel(requester.provider_harness, "External program")
  const executable = JSON.stringify(requester.executable).replace(/[\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/g,
    char => `\\u${char.charCodeAt(0).toString(16).padStart(4, "0")}`)
  return [`Requester: ${harness} · PID ${requester.pid}`, `Executable: ${executable}`,
    `Process start: ${requester.process_start_id} · Exec version: ${requester.process_exec_version}`]
}

/** The requester as one short name for a card's origin, e.g. "External program (PID 88)". */
export function kernelAccessRequesterName(requester: KernelAccessRequester): string | null {
  return kernelAccessRequesterLabels(requester)[0]?.replace(/^Requester:\s*/, "").replace(/\s*·\s*PID\s+(\d+)$/, " (PID $1)") ?? null
}
