// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { requestableAgentAlias } from "./agent-spawn.js"

export { requestableAgentAlias, spawnAgentRequest } from "./agent-spawn.js"
export type SpawnAgentBatchItem = {
  readonly provider?: string | null
  readonly accountProfile?: string | null
  readonly alias?: string | null
  readonly model?: string | null
  readonly effort?: string | null
  readonly executionMode?: "build" | "plan" | null
  readonly permissionLevel?: "required" | "yolo" | null
  readonly worktreeId?: string | null
  readonly kernelRef?: string | null
  readonly sliceRef?: string | null
}

function normalizedBatchAgentAlias(alias: string | null | undefined): string | null {
  return requestableAgentAlias(alias)?.toLowerCase() ?? null
}

export function spawnAgentsRequest(sessionId: string, agents: readonly SpawnAgentBatchItem[]) {
  const aliases = new Set<string>()
  for (const agent of agents) {
    const alias = normalizedBatchAgentAlias(agent.alias)
    if (!alias) {
      continue
    }
    if (aliases.has(alias)) {
      throw new Error(`batch spawn contains duplicate agent alias: ${agent.alias}`)
    }
    aliases.add(alias)
  }
  return {
    SpawnAgents: {
      session_id: sessionId,
      agents: agents.map((agent) => ({
        provider: agent.provider ?? null,
        ...(agent.accountProfile?.trim() ? { account_profile: agent.accountProfile.trim() } : {}),
        alias: requestableAgentAlias(agent.alias),
        model: agent.model ?? null,
        effort: agent.effort?.trim() || null,
        execution_mode: agent.executionMode ?? null,
        permission_level: agent.permissionLevel ?? null,
        worktree_id: agent.worktreeId ?? null,
        kernel_ref: agent.kernelRef?.trim() || null,
        ...(agent.sliceRef?.trim() ? { slice_ref: agent.sliceRef.trim() } : {}),
        worktree_placement: null,
      })),
    },
  }
}

export function importExternalProviderAgentRequest(
  sessionId: string,
  externalSessionId: string,
  options: {
    readonly alias?: string | null
    readonly provider?: string | null
    readonly model?: string | null
    readonly effort?: string | null
    readonly focus?: boolean | null
  } = {},
) {
  return {
    ImportExternalProviderAgent: {
      session_id: sessionId,
      external_session_id: externalSessionId,
      alias: options.alias ?? null,
      provider: options.provider ?? null,
      model: options.model ?? null,
      effort: options.effort ?? null,
      focus: options.focus ?? true,
    },
  }
}

export function undoTurnRequest(sessionId: string, agentRef?: string | null, turnRef?: string | null) {
  return {
    UndoTurn: {
      session_id: sessionId,
      agent_ref: agentRef?.trim() || null,
      turn_ref: turnRef?.trim() || null,
    },
  }
}

export function forkAgentRequest(sessionId: string, sourceAgentRef?: string | null, alias?: string | null) {
  return {
    ForkAgent: {
      session_id: sessionId,
      source_agent_ref: sourceAgentRef?.trim() || null,
      alias: alias?.trim() || null,
    },
  }
}

export function aliasAgentRequest(sessionId: string, agentId: string, alias: string) {
  return {
    AliasAgent: {
      session_id: sessionId,
      agent_id: agentId,
      alias,
    },
  }
}

export function aliasSessionRequest(sessionId: string, alias: string) {
  return {
    AliasSession: {
      session_id: sessionId,
      alias,
    },
  }
}

export { updateAgentConfigRequest, updateAgentProfileRequest } from "./agent-configuration.js"

export type AgentSubstituteAction =
  | {
    Add: {
      provider: string
      model: string
      variant?: string | null
      account_profile?: string | null
      kernel_id?: string | null
      worktree_id?: string | null
    }
  }
  | { Remove: { index: number } }
  | { Move: { from_index: number; to_index: number } }
  | { Clear: Record<string, never> }
  // Kernels below protocol 397 only: leave the substitute they keep running.
  | { Primary: Record<string, never> }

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

export function destroyAgentRequest(sessionId: string, agentId: string) {
  return {
    DestroyAgent: {
      session_id: sessionId,
      agent_id: agentId,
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

export { acknowledgeAgentOutputSeenRequest } from "./agent-output.js"

export function listMetaagentEventsRequest(
  sessionId: string,
  metaagentId: string,
  options: {
    readonly limit?: number | null
    readonly status?: string | null
    readonly kind?: string | null
  } = {},
) {
  return {
    ListMetaagentEvents: {
      session_id: sessionId,
      metaagent_id: metaagentId,
      limit: options.limit ?? null,
      status: options.status ?? null,
      kind: options.kind ?? null,
    },
  }
}

export function searchMetaagentCommandsRequest(
  sessionId: string,
  metaagentId: string,
  options: {
    readonly query?: string | null
    readonly tag?: string | null
    readonly scope?: string | null
    readonly mutates?: boolean | null
    readonly policy?: string | null
    readonly limit?: number | null
  } = {},
) {
  return {
    SearchMetaagentCommands: {
      session_id: sessionId,
      metaagent_id: metaagentId,
      query: options.query?.trim() || null,
      tag: options.tag?.trim() || null,
      scope: options.scope?.trim() || null,
      mutates: options.mutates ?? null,
      policy: options.policy?.trim() || null,
      limit: options.limit ?? null,
    },
  }
}

export function getMetaagentTurnOverviewRequest(
  sessionId: string,
  metaagentId: string,
  options: {
    readonly agentRef?: string | null
    readonly turnRef?: string | null
    readonly turnsBack?: number | null
    readonly limit?: number | null
  } = {},
) {
  return {
    GetMetaagentTurnOverview: {
      session_id: sessionId,
      metaagent_id: metaagentId,
      agent_ref: options.agentRef?.trim() || null,
      turn_ref: options.turnRef?.trim() || null,
      turns_back: options.turnsBack ?? null,
      limit: options.limit ?? null,
    },
  }
}

export function getMetaagentTurnBlobRequest(
  sessionId: string,
  metaagentId: string,
  blobId: string,
) {
  return {
    GetMetaagentTurnBlob: {
      session_id: sessionId,
      metaagent_id: metaagentId,
      blob_id: blobId,
    },
  }
}

export function readMetaagentEventRequest(sessionId: string, metaagentId: string, eventId: string) {
  return {
    ReadMetaagentEvent: {
      session_id: sessionId,
      metaagent_id: metaagentId,
      event_id: eventId,
    },
  }
}

export function ackMetaagentEventsRequest(
  sessionId: string,
  metaagentId: string,
  options: {
    readonly eventId?: string | null
    readonly eventIds?: readonly string[] | null
    readonly upToSequence?: number | null
  },
) {
  return {
    AckMetaagentEvents: {
      session_id: sessionId,
      metaagent_id: metaagentId,
      event_id: options.eventId ?? null,
      event_ids: options.eventIds ?? null,
      up_to_sequence: options.upToSequence ?? null,
    },
  }
}

export const accountBoundSubstitutesMinimumProtocolVersion = 274
export const orderedSubstitutesMinimumProtocolVersion = 286

export function kernelSupportsAccountBoundSubstitutes(protocolVersion: number | null | undefined): boolean {
  return typeof protocolVersion === "number"
    && protocolVersion >= accountBoundSubstitutesMinimumProtocolVersion
}

export function kernelSupportsOrderedSubstitutes(protocolVersion: number | null | undefined): boolean {
  return Number.isFinite(protocolVersion)
    && Number(protocolVersion) >= orderedSubstitutesMinimumProtocolVersion
}
