import type { UsageLimitStopAction } from "./kernel-types-runtime.js"

export function aliasAgentRequest(sessionId: string, agentId: string, alias: string) {
  return {
    AliasAgent: {
      session_id: sessionId,
      agent_id: agentId,
      alias,
    },
  }
}

export function spawnAgentRequest(
  sessionId: string,
  provider?: string | null,
  alias?: string,
  model?: string | null,
  worktreeId?: string,
  effort?: string | null,
  executionMode?: "build" | "plan",
  permissionLevel?: "required" | "yolo",
  kernelRef?: string,
  worktreePlacement?: Record<string, unknown>,
  sliceRef?: string,
  accountProfile?: string | null,
  maxContextTokens?: number | null,
  serviceTier?: string | null,
) {
  return {
    SpawnAgent: {
      session_id: sessionId,
      provider: provider ?? null,
      ...(accountProfile ? { account_profile: accountProfile } : {}),
      alias: alias ?? null,
      model: model ?? null,
      effort: effort ?? null,
      ...(serviceTier ? { service_tier: serviceTier } : {}),
      ...(maxContextTokens ? { max_context_tokens: maxContextTokens } : {}),
      execution_mode: executionMode ?? null,
      permission_level: permissionLevel ?? null,
      worktree_id: worktreeId ?? null,
      kernel_ref: kernelRef ?? null,
      slice_ref: sliceRef ?? null,
      worktree_placement: worktreePlacement ?? null,
    },
  }
}

export type SpawnAgentBatchItem = {
  provider?: string | null
  accountProfile?: string | null
  alias?: string | null
  model?: string | null
  worktreeId?: string | null
  effort?: string | null
  serviceTier?: string | null
  maxContextTokens?: number | null
  executionMode?: "build" | "plan" | null
  permissionLevel?: "required" | "yolo" | null
  kernelRef?: string | null
  worktreePlacement?: Record<string, unknown> | null
  sliceRef?: string | null
}

export function spawnAgentsRequest(sessionId: string, agents: SpawnAgentBatchItem[]) {
  return {
    SpawnAgents: {
      session_id: sessionId,
      agents: agents.map((agent) => ({
        provider: agent.provider ?? null,
        ...(agent.accountProfile ? { account_profile: agent.accountProfile } : {}),
        alias: agent.alias ?? null,
        model: agent.model ?? null,
        effort: agent.effort ?? null,
        ...(agent.serviceTier ? { service_tier: agent.serviceTier } : {}),
        ...(agent.maxContextTokens ? { max_context_tokens: agent.maxContextTokens } : {}),
        execution_mode: agent.executionMode ?? null,
        permission_level: agent.permissionLevel ?? null,
        worktree_id: agent.worktreeId ?? null,
        kernel_ref: agent.kernelRef ?? null,
        slice_ref: agent.sliceRef ?? null,
        worktree_placement: agent.worktreePlacement ?? null,
      })),
    },
  }
}

export function undoTurnRequest(sessionId: string, agentRef?: string | null, turnRef?: string | null) {
  return {
    UndoTurn: {
      session_id: sessionId,
      agent_ref: agentRef ?? null,
      turn_ref: turnRef ?? null,
    },
  }
}

export function forkAgentRequest(sessionId: string, sourceAgentRef?: string | null, alias?: string | null) {
  return {
    ForkAgent: {
      session_id: sessionId,
      source_agent_ref: sourceAgentRef ?? null,
      alias: alias ?? null,
    },
  }
}

export function updateAgentConfigRequest(options: {
  sessionId: string
  agentId: string
  executionMode?: "build" | "plan" | null
  clearExecutionMode?: boolean
  permissionLevel?: "required" | "yolo" | null
  clearPermissionLevel?: boolean
  maxContextTokens?: number | null
  clearMaxContextTokens?: boolean
  workspaceId?: string | null
  clearWorkspaceId?: boolean
  worktreeId?: string | null
  clearWorktreeId?: boolean
  /** The agent's lasting instructions, sent alone; an empty text removes them. */
  instructions?: string
  /** Settles the agent's usage-limit stop; sent alone. */
  usageLimit?: UsageLimitStopAction | null
  reason?: string | null
}) {
  return {
    UpdateAgentConfig: {
      session_id: options.sessionId,
      agent_id: options.agentId,
      execution_mode: options.executionMode ?? null,
      clear_execution_mode: options.clearExecutionMode ?? false,
      permission_level: options.permissionLevel ?? null,
      clear_permission_level: options.clearPermissionLevel ?? false,
      max_context_tokens: options.maxContextTokens ?? null,
      clear_max_context_tokens: options.clearMaxContextTokens ?? false,
      workspace_id: options.workspaceId ?? null,
      clear_workspace_id: options.clearWorkspaceId ?? false,
      worktree_id: options.worktreeId ?? null,
      clear_worktree_id: options.clearWorktreeId ?? false,
      ...(options.instructions !== undefined ? { instructions: options.instructions } : {}),
      ...(options.usageLimit ? { usage_limit: options.usageLimit } : {}),
      ...(options.reason ? { reason: options.reason } : {}),
    },
  }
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
      ...(options.accountProfile ? { account_profile: options.accountProfile } : {}),
      model: options.model ?? null,
      effort: options.effort ?? null,
      clear_effort: options.clearEffort ?? false,
      ...(options.serviceTier !== undefined ? { service_tier: options.serviceTier } : {}),
      ...(options.clearServiceTier ? { clear_service_tier: true } : {}),
    },
  }
}

export type AgentSubstituteAction =
  | { Add: { provider: string; model: string; variant?: string | null; account_profile?: string | null; kernel_id?: string | null; worktree_id?: string | null } }
  | { Remove: { index: number } }
  | { Move: { from_index: number; to_index: number } }
  | { Clear: Record<string, never> }
  | { SetTimeout: { timeout_ms?: number | null } }

export function updateAgentSubstitutesRequest(options: {
  sessionId: string
  agentId: string
  action: AgentSubstituteAction
}) {
  return {
    UpdateAgentSubstitutes: {
      session_id: options.sessionId,
      agent_id: options.agentId,
      action: options.action,
    },
  }
}

export function moveAgentToRemoteRequest(sessionId: string, agentRef: string, machineRef: string) {
  return {
    MoveAgentToRemote: {
      session_id: sessionId,
      agent_ref: agentRef,
      machine_ref: machineRef,
    },
  }
}

export function moveAgentToLocalRequest(sessionId: string, agentRef: string) {
  return {
    MoveAgentToLocal: {
      session_id: sessionId,
      agent_ref: agentRef,
    },
  }
}

export function hideAgentRequest(sessionId: string, agentId: string, hidden: boolean) {
  return { HideAgent: { session_id: sessionId, agent_id: agentId, hidden } }
}

export function destroyAgentRequest(sessionId: string, agentId: string) {
  return {
    DestroyAgent: {
      session_id: sessionId,
      agent_id: agentId,
    },
  }
}

export function deleteFinishedAgentsRequest(sessionId: string, agentId: string, dryRun = false) {
  return {
    DeleteFinishedAgents: {
      session_id: sessionId,
      agent_id: agentId,
      ...(dryRun ? { dry_run: true } : {}),
    },
  }
}

export function focusAgentRequest(sessionId: string, agentId: string) {
  return {
    FocusAgent: {
      session_id: sessionId,
      agent_id: agentId,
    },
  }
}

export function cycleAgentFocusRequest(sessionId: string) {
  return {
    CycleAgentFocus: {
      session_id: sessionId,
    },
  }
}

export function listAgentsRequest(sessionId: string) {
  return {
    ListAgents: {
      session_id: sessionId,
    },
  }
}

// MP-08 / MP-09 / MP-10 / MP-11: arm on the executing kernel, before submission.
export function setAgentDeadlineRequest(sessionId: string, agentId: string, deadlineMs: number | null) {
  return { SetAgentDeadline: { session_id: sessionId, agent_id: agentId, deadline_ms: deadlineMs } }
}
// Only the user places an agent in the agent tree; `null` makes it a root.
export function setAgentParentRequest(sessionId: string, agentId: string, parentAgentId: string | null) {
  return { SetAgentParent: { session_id: sessionId, agent_id: agentId, parent_agent_id: parentAgentId } }
}
export function getAgentDeadlineRequest(sessionId: string, agentId: string) {
  return { GetAgentDeadline: { session_id: sessionId, agent_id: agentId } }
}

/** Requires local protocol 638. Restores the source route of a pending Move/Return. */
export function abortAgentMoveRequest(sessionId: string, agentRef: string, localProtocol: number) {
  if (!Number.isInteger(localProtocol) || localProtocol < 638) {
    throw new Error("Cancelling a pending Move requires kernel protocol 638; update the kernel first")
  }
  return { MoveAgentToLocal: { session_id: sessionId, agent_ref: agentRef, abort_pending: true } }
}

// The sub-agents below one agent, in creation order; the state of each is one word.
export function listDescendantsRequest(sessionId: string, agentId: string) {
  return { ListDescendants: { session_id: sessionId, agent_id: agentId } }
}
