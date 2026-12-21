// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Reads the extension audit of a Room's agents from the kernel. One agent whose audit the
// kernel will not give (for example an agent of another person's machine) does not hide the
// others': it is reported on its own.
import { getPublicSnapshotRequest, listHomeExtensionAuditRequest, type KernelLink } from "@chariox/terminal-domain"

import { auditEntries, type AuditEntry } from "./programs/extension-audit.js"
import { roomScopesFromResponse } from "./programs/room-scope.js"

export interface RoomAuditReading {
  readonly entries: Readonly<Record<string, readonly AuditEntry[]>>
  /** Why the audit of an agent could not be read, by agent id. */
  readonly problems: Readonly<Record<string, string>>
}

const reason = (error: unknown) => error instanceof Error ? error.message : String(error)

/** `refs` remembers each agent's kernel ref (not its id) between reads. */
export async function readRoomAudit(link: KernelLink, roomId: string, agentIds: readonly string[], refs: Map<string, string>): Promise<RoomAuditReading> {
  const entries: Record<string, readonly AuditEntry[]> = {}
  const problems: Record<string, string> = {}
  if (agentIds.some(id => !refs.has(id))) {
    const reading = roomScopesFromResponse(await link.send(getPublicSnapshotRequest()))
    if (reading.kind === "unsupported") throw new Error(reading.reason)
    for (const agent of reading.scopes.find(scope => scope.roomId === roomId)?.agents ?? []) refs.set(agent.id, agent.agentRef)
  }
  await Promise.all(agentIds.map(async id => {
    const ref = refs.get(id)
    if (!ref) { problems[id] = "the machine does not list this agent in the Room"; return }
    try {
      const reply = await link.send<{ HomeExtensionAuditListed?: { events?: Record<string, unknown>[] } }>(listHomeExtensionAuditRequest(ref, 50))
      entries[id] = auditEntries(reply.HomeExtensionAuditListed?.events ?? [])
    } catch (error) {
      problems[id] = reason(error)
    }
  }))
  return { entries, problems }
}
