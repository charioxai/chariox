// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1473: what the person kept on an App's first-use card (app_agent_prompt) for each of their agents, read for Settings > Apps.
import type { AppAgentPermissionSummary } from "@chariox/kernel-client/notifications"
import { mergeValue } from "./merge.js"
import { defineResource, installationParams } from "./resource.js"

export interface AppAgentPermission {
  readonly agentId: string
  /** Empty when the agent is gone. */
  readonly agentName: string
  readonly decision: AppAgentPermissionSummary["decision"]
  readonly decidedAtMs: number
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

/** Reads the kernel's `AppAgentPermissions` answer (to List or Revoke); anything else is not a list. */
export function appAgentPermissionsFromReply(reply: unknown): readonly AppAgentPermission[] | undefined {
  if (!isRecord(reply) || !isRecord(reply.AppAgentPermissions)) return undefined
  return appAgentPermissionsResource.sanitize(reply.AppAgentPermissions.permissions)
}

/** Per-installation kept Always/Deny answers; the kernel's whole list replaces the remembered one. */
export const appAgentPermissionsResource = defineResource<readonly AppAgentPermission[], { readonly installationId: string }>({
  name: "app.agent_permissions", scope: "kernel", params: installationParams, cache: "memory", maxBytes: 32 * 1024, schema: 1, revision: "kernel-request", feed: null,
  owners: ["settings"],
  sanitize: value => {
    if (!Array.isArray(value)) return undefined
    return value.flatMap((entry): AppAgentPermission[] => {
      if (!isRecord(entry)) return []
      const agentId = entry.agentId ?? entry.agent_id, agentName = entry.agentName ?? entry.agent_name
      const decision = entry.decision, decidedAtMs = entry.decidedAtMs ?? entry.decided_at_ms
      if (typeof agentId !== "string" || !agentId || (decision !== "always" && decision !== "deny")) return []
      return [{ agentId, agentName: typeof agentName === "string" ? agentName : "", decision, decidedAtMs: typeof decidedAtMs === "number" && Number.isFinite(decidedAtMs) ? decidedAtMs : 0 }]
    }).slice(0, 256)
  },
  merge: mergeValue,
})
