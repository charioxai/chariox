// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { mergeById } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { isRecord, withoutSecretShapedFields } from "../data/sanitize.js"
import type { OutlineKernel } from "../navigator/outline.js"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { kernelAccessMinimumProtocolVersion, supportsKernelAccessProtocol } from "@chariox/kernel-transport/kernel-access-protocol"

/** External agent harness identifier reported by the kernel (for example a provider id from the kernel registry). */
export type ExternalAgentHarness = string

export type ExternalAgentAccessTerm = "until_holder_exits" | { readonly minutes: number }

export type CoveredKernelAccessProcess = {
  readonly pid: number
  readonly start: number
  readonly executable: string
}

export type ExternalAgentAccessGrantRecord = {
  readonly grantId: string
  /** 0 for an agent on another machine of the owner; `holderExecutable` then says which agent on which machine. */
  readonly holderPid: number
  readonly holderExecutable: string
  readonly holderHarness: ExternalAgentHarness | null
  readonly term: ExternalAgentAccessTerm | null
  readonly expiresAtMs: number | null
  readonly covered: readonly CoveredKernelAccessProcess[]
}

const HARNESS_ID = /^[a-z0-9][a-z0-9._-]{0,63}$/i
const KERNEL_ACCESS_PENDING_PREFIX = "Kernel access is not available on this connection yet."

/** True while a connected link has not received its passkey/kernel-access feed yet (transient startup race). */
export function isKernelAccessPendingError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error)
  return message.startsWith(KERNEL_ACCESS_PENDING_PREFIX)
}

function parseHarness(value: unknown): ExternalAgentHarness | null {
  if (typeof value !== "string") return null
  const trimmed = value.trim()
  return HARNESS_ID.test(trimmed) ? trimmed : null
}

function parseTerm(value: unknown): ExternalAgentAccessTerm | null {
  if (value === "until_holder_exits") return "until_holder_exits"
  if (isRecord(value) && typeof value.minutes === "number" && Number.isFinite(value.minutes) && value.minutes > 0) {
    return { minutes: value.minutes }
  }
  return null
}

function parseCovered(value: unknown): readonly CoveredKernelAccessProcess[] {
  if (!Array.isArray(value)) return []
  const result: CoveredKernelAccessProcess[] = []
  for (const item of value) {
    if (!isRecord(item)) continue
    if (typeof item.pid !== "number" || !Number.isInteger(item.pid) || item.pid <= 0) continue
    if (typeof item.start !== "number" || !Number.isFinite(item.start)) continue
    if (typeof item.executable !== "string" || !item.executable) continue
    result.push({ pid: item.pid, start: item.start, executable: item.executable })
  }
  return result
}

function sanitizeGrantRecord(value: unknown): ExternalAgentAccessGrantRecord | null {
  if (!isRecord(value)) return null
  const clean = withoutSecretShapedFields(value)
  if (!isRecord(clean)) return null
  if (typeof clean.grantId !== "string" || !clean.grantId) return null
  if (typeof clean.holderPid !== "number" || !Number.isInteger(clean.holderPid) || clean.holderPid < 0) return null
  if (typeof clean.holderExecutable !== "string" || !clean.holderExecutable) return null
  const harness = parseHarness(clean.holderHarness)
  const expiresAtMs = typeof clean.expiresAtMs === "number" && Number.isFinite(clean.expiresAtMs)
    ? clean.expiresAtMs
    : null
  return {
    grantId: clean.grantId,
    holderPid: clean.holderPid,
    holderExecutable: clean.holderExecutable,
    holderHarness: harness,
    term: parseTerm(clean.term),
    expiresAtMs,
    covered: parseCovered(clean.covered),
  }
}

/** True when a kernel is connected and speaks the kernel-access list/revoke protocol. */
export const kernelListsAccessGrants = (kernel: OutlineKernel): boolean =>
  kernel.connectivity.state === "connected"
  && supportsKernelAccessProtocol(kernel.connectivity.protocol, kernelAccessMinimumProtocolVersion)

/** Validates one `ListKernelAccessGrants` wire response at the kernel boundary. */
export function parseKernelAccessGrants(reply: Record<string, unknown>): readonly ExternalAgentAccessGrantRecord[] {
  if (!isRecord(reply.KernelAccessGrantsListed)) {
    throw new Error("The machine did not return its external agent access list.")
  }
  const rawGrants = reply.KernelAccessGrantsListed.grants
  if (!Array.isArray(rawGrants)) return []
  const grants: ExternalAgentAccessGrantRecord[] = []
  for (const item of rawGrants) {
    if (!isRecord(item)) continue
    if (typeof item.grant_id !== "string" || !item.grant_id) continue
    if (typeof item.holder_pid !== "number" || !Number.isInteger(item.holder_pid) || item.holder_pid < 0) continue
    if (typeof item.holder_executable !== "string" || !item.holder_executable) continue
    const harness = parseHarness(item.holder_harness)
    const expiresAtMs = typeof item.expires_at_ms === "number" && Number.isFinite(item.expires_at_ms)
      ? item.expires_at_ms
      : null
    grants.push({
      grantId: item.grant_id,
      holderPid: item.holder_pid,
      holderExecutable: item.holder_executable,
      holderHarness: harness,
      term: parseTerm(item.term),
      expiresAtMs,
      covered: parseCovered(item.covered),
    })
  }
  return grants
}

/** Per-kernel external agent access grants held in memory so transient failures or reconnects preserve remembered rows. */
export const kernelAccessGrantsResource = defineResource<readonly ExternalAgentAccessGrantRecord[], undefined>({
  name: "kernel_access.grants",
  scope: "kernel",
  params: noParams,
  cache: "memory",
  maxBytes: 128 * 1024,
  schema: 1,
  revision: "kernel-poll",
  feed: null,
  owners: ["settings"],
  sanitize: value => {
    if (!Array.isArray(value)) return undefined
    const grants: ExternalAgentAccessGrantRecord[] = []
    for (const item of value) {
      const sanitized = sanitizeGrantRecord(item)
      if (!sanitized) return undefined
      grants.push(sanitized)
    }
    return grants
  },
  merge: mergeById(grant => grant.grantId),
})

type KernelRequester = (kernelId: KernelId, request: KernelRequest) => Promise<Record<string, unknown>>

export interface KernelAccessGrantsService {
  list(kernelId: KernelId): Promise<readonly ExternalAgentAccessGrantRecord[]>
  revoke(kernelId: KernelId, grantId: string | null): Promise<void>
}

export function startKernelAccessGrants(request: KernelRequester): KernelAccessGrantsService {
  return {
    async list(kernelId) {
      const reply = await request(kernelId, { ListKernelAccessGrants: {} } as never)
      return parseKernelAccessGrants(reply)
    },
    async revoke(kernelId, grantId) {
      const reply = await request(kernelId, { RevokeKernelAccessGrant: { grant_id: grantId } } as never)
      if (!("KernelAccessRevoked" in reply)) throw new Error("The machine did not confirm the revocation.")
    },
  }
}
