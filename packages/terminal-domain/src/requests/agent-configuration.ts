// SPDX-License-Identifier: AGPL-3.0-only
import type { UsageLimitAction } from "../room/usage-limit-stop.js"

export function updateAgentConfigRequest(options: {
  sessionId: string
  agentId: string
  executionMode?: "build" | "plan" | null
  clearExecutionMode?: boolean
  permissionLevel?: "required" | "yolo" | null
  clearPermissionLevel?: boolean
  workspaceId?: string | null
  clearWorkspaceId?: boolean
  worktreeId?: string | null
  clearWorktreeId?: boolean
  /** Settles the agent's usage-limit stop; sent alone. */
  usageLimit?: UsageLimitAction
}) {
  return {
    UpdateAgentConfig: {
      session_id: options.sessionId,
      agent_id: options.agentId,
      execution_mode: options.executionMode ?? null,
      clear_execution_mode: options.clearExecutionMode ?? false,
      permission_level: options.permissionLevel ?? null,
      clear_permission_level: options.clearPermissionLevel ?? false,
      workspace_id: options.workspaceId ?? null,
      clear_workspace_id: options.clearWorkspaceId ?? false,
      worktree_id: options.worktreeId ?? null,
      clear_worktree_id: options.clearWorktreeId ?? false,
      ...(options.usageLimit ? { usage_limit: options.usageLimit } : {}),
    },
  }
}

export const serviceTierMinimumProtocolVersion = 1017

export function kernelSupportsServiceTier(protocol: number | null | undefined): boolean {
  return typeof protocol === "number" && Number.isInteger(protocol) && protocol >= serviceTierMinimumProtocolVersion
}

export function kernelEntrySupportsServiceTier(
  kernel: { readonly connectivity: { readonly state: string; readonly protocol?: number | null } } | null | undefined,
): boolean {
  if (!kernel) return false
  if (kernel.connectivity.state === "connected") return kernelSupportsServiceTier(kernel.connectivity.protocol)
  return kernel.connectivity.state !== "needs-update"
}

export function updateAgentProfileRequest(options: {
  sessionId: string
  agentId: string
  provider?: string | null
  accountProfile?: string | null
  model?: string | null
  effort?: string | null
  clearEffort?: boolean
  serviceTier?: string | null
  clearServiceTier?: boolean
}) {
  return {
    UpdateAgentProfile: {
      session_id: options.sessionId,
      agent_id: options.agentId,
      provider: options.provider ?? null,
      ...(options.accountProfile !== undefined ? { account_profile: options.accountProfile } : {}),
      model: options.model ?? null,
      effort: options.effort ?? null,
      clear_effort: options.clearEffort ?? false,
      ...(options.serviceTier !== undefined ? { service_tier: options.serviceTier } : {}),
      ...(options.clearServiceTier ? { clear_service_tier: true } : {}),
    },
  }
}
