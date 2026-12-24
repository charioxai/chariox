// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** The decision a person sends for a stop (`UpdateAgentConfig.usage_limit`). */
export type UsageLimitAction =
  | { readonly action: "resume_when_back" }
  | { readonly action: "not_now" }
  | { readonly action: "cancel" }
  | { readonly action: "continue_on"; readonly account_profile: string }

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
  /** The agent's lasting instructions, sent alone; an empty text removes them. */
  instructions?: string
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
      ...(options.instructions !== undefined ? { instructions: options.instructions } : {}),
      ...(options.usageLimit ? { usage_limit: options.usageLimit } : {}),
    },
  }
}

export const serviceTierMinimumProtocolVersion = 1017

export function kernelSupportsServiceTier(protocol: number | null | undefined): boolean {
  return typeof protocol === "number" && Number.isInteger(protocol) && protocol >= serviceTierMinimumProtocolVersion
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
