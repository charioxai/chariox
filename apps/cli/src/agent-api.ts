import { withCompactedReceiptAgent } from "@chariox/kernel-client/runtime-session-normalization"
import {
  normalizeRuntimeSession,
  type AgentInstance,
  type RuntimeSession,
} from "./cli-types.js"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "@chariox/kernel-client"
import type { LocalIpcClient } from "./ipc.js"
import {
  abortAgentMoveRequest,
  aliasAgentRequest,
  cycleAgentFocusRequest,
  destroyAgentRequest,
  focusAgentRequest,
  forkAgentRequest,
  moveAgentToLocalRequest,
  moveAgentToRemoteRequest,
  spawnAgentRequest,
  spawnAgentsRequest,
  updateAgentConfigRequest,
  updateAgentProfileRequest,
  updateAgentSubstitutesRequest,
  undoTurnRequest,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"
import type { AgentForkPayload, TurnUndoResult } from "./cli-types.js"

export type UpdateAgentConfigOptions = {
  executionMode?: "build" | "plan" | null
  clearExecutionMode?: boolean
  permissionLevel?: "required" | "yolo" | null
  clearPermissionLevel?: boolean
}

export type UpdateAgentProfileOptions = {
  provider?: string | null
  accountProfile?: string | null
  model?: string | null
  effort?: string | null
  clearEffort?: boolean
}

export type SpawnAgentOptions = {
  provider?: string | null | undefined
  accountProfile?: string | null | undefined
  alias?: string | undefined
  model?: string | null | undefined
  effort?: string | null | undefined
  worktreeId?: string | undefined
  kernelRef?: string | undefined
  worktreePlacement?: Record<string, unknown> | undefined
  sliceRef?: string | undefined
}

export type SpawnAgentsOptions = {
  agents: SpawnAgentOptions[]
}

export async function aliasAgent(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  alias: string,
): Promise<{ session: RuntimeSession; agent: AgentInstance }> {
  const response = await client.send<Record<string, unknown>>(aliasAgentRequest(sessionId, agentId, alias))
  const payload = expectVariant<{ session: RuntimeSession; agent: AgentInstance }>(response, "AgentAliased")
  return {
    ...payload,
    session: withCompactedReceiptAgent(normalizeRuntimeSession(payload.session), payload.agent),
  }
}

export async function cycleAgentFocus(
  client: LocalIpcClient,
  sessionId: string,
): Promise<AgentInstance | null> {
  const response = await client.send<Record<string, unknown>>(cycleAgentFocusRequest(sessionId))
  const payload = expectVariant<{ agent: AgentInstance | null }>(response, "AgentFocusCycled")
  return payload.agent
}

/** The new agent, and what the kernel applied to it beyond its record: absent when it has none. */
export type SpawnedAgent = {
  agent: AgentInstance
  deadline_ms?: number | null
  branch?: string | null
}

export async function spawnAgent(
  client: LocalIpcClient,
  sessionId: string,
  options: SpawnAgentOptions,
): Promise<SpawnedAgent> {
  const response = await client.send<Record<string, unknown>>(
    spawnAgentRequest(
      sessionId,
      options.provider,
      options.alias,
      options.model,
      options.worktreeId,
      options.effort,
      undefined,
      undefined,
      options.kernelRef,
      options.worktreePlacement,
      options.sliceRef,
      options.accountProfile,
    ),
  )
  return expectVariant<SpawnedAgent>(response, "AgentSpawned")
}

export async function spawnAgents(
  client: LocalIpcClient,
  sessionId: string,
  options: SpawnAgentsOptions,
): Promise<AgentInstance[]> {
  const response = await client.send<Record<string, unknown>>(
    spawnAgentsRequest(
      sessionId,
      options.agents.map((agent) => ({
        provider: agent.provider ?? null,
        accountProfile: agent.accountProfile ?? null,
        alias: agent.alias ?? null,
        model: agent.model ?? null,
        worktreeId: agent.worktreeId ?? null,
        effort: agent.effort ?? null,
        kernelRef: agent.kernelRef ?? null,
        worktreePlacement: agent.worktreePlacement ?? null,
        sliceRef: agent.sliceRef ?? null,
      })),
    ),
  )
  const payload = expectVariant<{ agents: AgentInstance[] }>(response, "AgentsSpawned")
  return payload.agents
}

export async function undoTurn(
  client: LocalIpcClient,
  sessionId: string,
  agentRef?: string | null,
  turnRef?: string | null,
): Promise<TurnUndoResult> {
  const response = await client.send<Record<string, unknown>>(undoTurnRequest(sessionId, agentRef, turnRef))
  const payload = expectVariant<{ result: TurnUndoResult }>(response, "TurnUndone")
  return payload.result
}

export async function forkAgent(
  client: LocalIpcClient,
  sessionId: string,
  sourceAgentRef?: string | null,
  alias?: string | null,
): Promise<AgentForkPayload> {
  const response = await client.send<Record<string, unknown>>(forkAgentRequest(sessionId, sourceAgentRef, alias))
  const payload = expectVariant<AgentForkPayload>(response, "AgentForked")
  return {
    ...payload,
    session: withCompactedReceiptAgent(normalizeRuntimeSession(payload.session), payload.agent),
  }
}

export async function destroyAgent(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
): Promise<void> {
  await client.send<Record<string, unknown>>(destroyAgentRequest(sessionId, agentId))
}

export async function focusAgent(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
): Promise<AgentInstance> {
  const response = await client.send<Record<string, unknown>>(focusAgentRequest(sessionId, agentId))
  const payload = expectVariant<{ agent: AgentInstance }>(response, "AgentFocused")
  return payload.agent
}

export async function updateAgentConfig(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  options: UpdateAgentConfigOptions,
): Promise<{ session: RuntimeSession; agent: AgentInstance }> {
  const response = await client.send<Record<string, unknown>>(
    updateAgentConfigRequest({
      sessionId,
      agentId,
      ...(options.executionMode !== undefined ? { executionMode: options.executionMode } : {}),
      ...(options.clearExecutionMode !== undefined ? { clearExecutionMode: options.clearExecutionMode } : {}),
      ...(options.permissionLevel !== undefined ? { permissionLevel: options.permissionLevel } : {}),
      ...(options.clearPermissionLevel !== undefined ? { clearPermissionLevel: options.clearPermissionLevel } : {}),
    }),
  )
  const payload = expectVariant<{ session: RuntimeSession; agent: AgentInstance }>(response, "AgentConfigUpdated")
  return {
    ...payload,
    session: withCompactedReceiptAgent(normalizeRuntimeSession(payload.session), payload.agent),
  }
}

export async function updateAgentProfile(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  options: UpdateAgentProfileOptions,
): Promise<{ session: RuntimeSession; agent: AgentInstance }> {
  const response = await client.send<Record<string, unknown>>(
    updateAgentProfileRequest({
      sessionId,
      agentId,
      ...(options.provider !== undefined ? { provider: options.provider } : {}),
      ...(options.accountProfile !== undefined ? { accountProfile: options.accountProfile } : {}),
      ...(options.model !== undefined ? { model: options.model } : {}),
      ...(options.effort !== undefined ? { effort: options.effort } : {}),
      ...(options.clearEffort !== undefined ? { clearEffort: options.clearEffort } : {}),
    }),
  )
  const payload = expectVariant<{ session: RuntimeSession; agent: AgentInstance }>(response, "AgentProfileUpdated")
  return {
    ...payload,
    session: withCompactedReceiptAgent(normalizeRuntimeSession(payload.session), payload.agent),
  }
}

export async function updateAgentSubstitutes(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  action: Record<string, unknown>,
): Promise<{ session: RuntimeSession; agent: AgentInstance }> {
  const response = await client.send<Record<string, unknown>>(
    updateAgentSubstitutesRequest({
      sessionId,
      agentId,
      action: action as never,
    }),
  )
  const payload = expectVariant<{ session: RuntimeSession; agent: AgentInstance }>(response, "AgentConfigUpdated")
  return {
    ...payload,
    session: withCompactedReceiptAgent(normalizeRuntimeSession(payload.session), payload.agent),
  }
}

/** While the agent's turn runs the kernel answers at once with the agent holding the waiting Move. */
export async function moveAgent(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  destination: string | null,
): Promise<AgentInstance> {
  const response = await client.send<Record<string, unknown>>(
    destination === null
      ? moveAgentToLocalRequest(sessionId, agentId)
      : moveAgentToRemoteRequest(sessionId, agentId, destination),
  )
  return expectVariant<{ agent: AgentInstance }>(response, destination === null ? "AgentMovedToLocal" : "AgentMovedToRemote").agent
}

export async function cancelAgentMove(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
): Promise<void> {
  const response = await client.send<Record<string, unknown>>(
    // The client refuses this request on a kernel older than its cancellation protocol.
    abortAgentMoveRequest(sessionId, agentId, LOCAL_DAEMON_PROTOCOL_VERSION),
  )
  expectVariant<{ agent: AgentInstance }>(response, "AgentMoveAborted")
}
