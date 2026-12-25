// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1998: one list "Addresses" for every agent HTTP address on a kernel (agent, Room, on/off, and who can open each).
// Lazy: only Settings imports this module (deep, from dist), never the package index, so none of it is on the first load.

import { mergeById } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { isRecord, text } from "../data/sanitize.js"
import type { KernelChangeResult, Navigator } from "../navigator/navigator.js"

export type KernelAddressAudience = "local" | "key" | "everybody"

/** One agent HTTP address on a kernel, with secret address keys stripped. */
export interface KernelAddress {
  readonly id: string
  readonly sessionId: string
  readonly roomName: string
  readonly agentId: string
  readonly agentName: string
  readonly route: string
  readonly methods: readonly string[]
  readonly enabled: boolean
  readonly audience: KernelAddressAudience
}

const audiences = new Set<KernelAddressAudience>(["local", "key", "everybody"])

export function addressAudienceLabel(audience: KernelAddressAudience): string {
  if (audience === "everybody") return "Everybody"
  if (audience === "key") return "People with a key"
  return "This computer only"
}

function classifyAudience(source: Record<string, unknown>): KernelAddressAudience {
  if (source.open_to_everybody === true) return "everybody"
  if (text(source.public_url)) return "key"
  return "local"
}

function readMethods(raw: unknown): readonly string[] {
  if (!Array.isArray(raw)) return []
  return raw.flatMap(item => {
    const value = text(item)
    return value ? [value.toUpperCase()] : []
  })
}

function compareAddresses(a: KernelAddress, b: KernelAddress): number {
  return a.roomName.localeCompare(b.roomName)
    || a.agentName.localeCompare(b.agentName)
    || a.route.localeCompare(b.route)
    || a.id.localeCompare(b.id)
}

/** Extracts every user-owned HTTP agent address from a kernel's `ListSessions` response. */
export function readKernelAddressesFromSessions(rawSessions: unknown): KernelAddress[] {
  if (!Array.isArray(rawSessions)) return []
  const list: KernelAddress[] = []
  for (const rawSession of rawSessions) {
    if (!isRecord(rawSession)) continue
    const sessionId = text(rawSession.id)
    if (!sessionId) continue
    const roomName = text(rawSession.alias) ?? sessionId
    const agentNames = new Map<string, string>()
    if (Array.isArray(rawSession.agents)) {
      for (const rawAgent of rawSession.agents) {
        if (!isRecord(rawAgent)) continue
        const id = text(rawAgent.id)
        if (!id) continue
        agentNames.set(id, text(rawAgent.alias) ?? text(rawAgent.name) ?? id)
      }
    }
    if (!Array.isArray(rawSession.agent_triggers)) continue
    for (const rawTrigger of rawSession.agent_triggers) {
      if (!isRecord(rawTrigger) || rawTrigger.responsible_for) continue
      const source = isRecord(rawTrigger.source) ? rawTrigger.source : null
      if (!source || source.kind !== "http") continue
      const id = text(rawTrigger.id)
      const agentId = text(rawTrigger.agent_id)
      if (!id || !agentId) continue
      list.push({
        id,
        sessionId,
        roomName,
        agentId,
        agentName: agentNames.get(agentId) ?? agentId,
        route: text(source.route) ?? "/",
        methods: readMethods(source.methods),
        enabled: rawTrigger.enabled === true,
        audience: classifyAudience(source),
      })
    }
  }
  return list.sort(compareAddresses)
}

function sanitizeAddress(raw: unknown): KernelAddress | null {
  if (!isRecord(raw)) return null
  const id = text(raw.id)
  const sessionId = text(raw.sessionId)
  const roomName = text(raw.roomName)
  const agentId = text(raw.agentId)
  const agentName = text(raw.agentName)
  const route = text(raw.route)
  const audience = text(raw.audience) as KernelAddressAudience | null
  if (!id || !sessionId || !roomName || !agentId || !agentName || !route || !audience || !audiences.has(audience)) return null
  return {
    id,
    sessionId,
    roomName,
    agentId,
    agentName,
    route,
    methods: readMethods(raw.methods),
    enabled: raw.enabled === true,
    audience,
  }
}

/** All HTTP addresses of one kernel, kept in memory for Settings > Addresses and merged stably by Room + trigger id. */
export const kernelAddressesResource = defineResource<readonly KernelAddress[], undefined>({
  name: "kernel.addresses",
  scope: "kernel",
  params: noParams,
  cache: "memory",
  maxBytes: 64 * 1024,
  schema: 1,
  revision: "kernel-request",
  feed: null,
  owners: ["settings"],
  sanitize: value => {
    if (isRecord(value) && Array.isArray(value.sessions)) return readKernelAddressesFromSessions(value.sessions)
    if (!Array.isArray(value)) return undefined
    return value.flatMap(entry => {
      const clean = sanitizeAddress(entry)
      return clean ? [clean] : []
    })
  },
  merge: mergeById<KernelAddress>(address => `${address.sessionId}/${address.id}`),
})

/** Reads every HTTP address on `kernelId` from `ListSessions` (does not build full Room snapshots). */
export async function fetchKernelAddresses(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: Parameters<Navigator["requestKernel"]>[0],
): Promise<readonly KernelAddress[]> {
  const reply = await navigator.requestKernel(kernelId, { ListSessions: {} })
  const listed = isRecord(reply) && isRecord(reply.SessionsListed) ? reply.SessionsListed : null
  if (!listed || !Array.isArray(listed.sessions)) throw new Error("The machine did not return its Rooms.")
  return readKernelAddressesFromSessions(listed.sessions)
}

/** Turns one agent HTTP address on or off through the kernel. */
export async function setKernelAddressEnabled(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: Parameters<Navigator["requestKernel"]>[0],
  sessionId: string,
  triggerId: string,
  enabled: boolean,
): Promise<KernelChangeResult> {
  try {
    const reply = await navigator.requestKernel(kernelId, {
      UpdateAgentTrigger: { session_id: sessionId, trigger_id: triggerId, enabled },
    })
    return isRecord(reply) && "AgentTriggerUpdated" in reply
      ? { changed: true }
      : { changed: false, reason: "The machine did not confirm the change. Try again." }
  } catch (error) {
    return { changed: false, reason: error instanceof Error ? error.message : String(error) }
  }
}
