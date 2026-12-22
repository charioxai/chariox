import {
  normalizeRuntimeSession,
  normalizeRoomState,
  normalizeRuntimeSessions,
  type RuntimeAttachment,
  type RuntimeSession,
} from "./cli-types.js"
import type { LocalIpcClient } from "./ipc.js"
import {
  aliasSessionRequest,
  attachToSessionRequest,
  attachSessionViewRequest,
  createSessionRequest,
  createWorkspaceWorktreeRequest,
  deleteSessionRequest,
  detachFromSessionRequest,
  endSessionRequest,
  getSessionStateRequest,
  listSessionsRequest,
  pauseMetaagentTaskRequest,
  resolveSessionRequest,
  resumeMetaagentTaskRequest,
  abortMetaagentTaskRequest,
  updateMetaagentTaskRequest,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"
import { resolvePendingWaitingRoomWorktreePath as resolvePendingWorktreePath } from "./waiting-room-worktrees.js"
import type { SessionProjectSelection } from "@chariox/kernel-client"
import type { SessionHistoryOutline } from "./cli-types.js"

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

export async function attachSessionView(client: LocalIpcClient, sessionId: string, clientId: string, preferredAgentId: string | null = null) {
  const response = await client.send<Record<string, unknown>>(attachSessionViewRequest(sessionId, clientId, preferredAgentId))
  const view = expectVariant<{
    attachment: RuntimeAttachment
    state: Record<string, unknown>
    history: Record<string, unknown>
  }>(response, "SessionViewAttached")
  if (!isPlainRecord(view.attachment)) throw new Error("initial view attachment malformed")
  const state = expectVariant<{
    session: RuntimeSession
    agent_activity?: RuntimeSession["agent_activity"] | null
    agent_activity_revision?: number | null
    room_workflows?: import("@chariox/kernel-client/kernel-types").RoomWorkflowInventory
    processes: import("@chariox/kernel-client/kernel-events").SessionProcess[]
    jobs?: import("@chariox/kernel-client/kernel-events").JobView[]
  }>(view.state, "SessionState")
  if (!isPlainRecord(state.session) || state.session.id !== sessionId || view.attachment.session_id !== sessionId) throw new Error("initial view session mismatch")
  const history = expectVariant<SessionHistoryOutline>(view.history, "SessionHistoryOutline")
  const historyAgents = Array.isArray(history.agents) ? history.agents : null
  const sessionAgents = Array.isArray(state.session.agents) ? state.session.agents : []
  if (!historyAgents) throw new Error("initial view history malformed")
  if (historyAgents.some(agent => !sessionAgents.some(visible => visible.id === agent.agent_id))) throw new Error("initial view history agent mismatch")
  return {
    attachment: view.attachment,
    session: normalizeRoomState({ ...state, session: { ...state.session, processes: state.processes, jobs: state.jobs ?? [], room_workflows: state.room_workflows, room_workflows_fresh: true } }),
    history: { ...history, agents: historyAgents.map(agent => ({ ...agent, loadedBlobs: Array.isArray(agent.prefetched_blobs) ? agent.prefetched_blobs : [] })) },
  }
}

export async function listSessions(client: LocalIpcClient): Promise<RuntimeSession[]> {
  const response = await client.send<Record<string, unknown>>(listSessionsRequest())
  const payload = expectVariant<{ sessions: RuntimeSession[] }>(response, "SessionsListed")
  if (!Array.isArray(payload.sessions)) throw new Error("The kernel returned an unexpected sessions list.")
  const finiteMs = (value: number) => (Number.isFinite(value) ? value : 0)
  return normalizeRuntimeSessions(payload.sessions).sort((left, right) => finiteMs(right.created_at_ms) - finiteMs(left.created_at_ms))
}

export async function createSession(
  client: LocalIpcClient,
  workspace: string,
  worktree: string,
  alias?: string,
  agentDefaults?: RuntimeSession["agent_defaults"],
  sliceRef?: string | null,
  workspaceLiveSyncMode?: "off" | "managed" | "tracked" | "unrestricted" | null,
  kernelRef?: string | null,
  worktreePlacement?: Record<string, unknown> | null,
  projectSelection?: SessionProjectSelection | null,
): Promise<RuntimeSession> {
  const resolvedWorktree = await resolvePendingWorktreePath(workspace, worktree, {
    createWorktree: async (workspacePath) => {
      const response = await client.send<Record<string, unknown>>(createWorkspaceWorktreeRequest(workspacePath))
      const created = expectVariant<Record<string, unknown>>(response, "WorkspaceWorktreeCreated")
      const wt = Object.hasOwn(created, "worktree") && isPlainRecord(created.worktree) ? created.worktree : undefined
      const wtPath = wt && Object.hasOwn(wt, "path") && typeof wt.path === "string" ? wt.path : ""
      if (!wtPath.trim()) throw new Error("The kernel returned an unexpected worktree path.")
      return wtPath
    },
  })
  const response = await client.send<Record<string, unknown>>(
    createSessionRequest(
      workspace,
      resolvedWorktree,
      alias,
      agentDefaults,
      sliceRef,
      workspaceLiveSyncMode,
      kernelRef,
      worktreePlacement,
      projectSelection,
    ),
  )
  const payload = expectVariant<{ session: RuntimeSession }>(response, "SessionCreated")
  return normalizeRuntimeSession(payload.session)
}

export async function resolveSession(
  client: LocalIpcClient,
  sessionRef: string,
  workspace: string,
): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(resolveSessionRequest(sessionRef, workspace))
  const payload = expectVariant<{ session: RuntimeSession }>(response, "SessionResolved")
  return normalizeRuntimeSession(payload.session)
}

export async function aliasSession(
  client: LocalIpcClient,
  sessionId: string,
  alias: string,
): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(aliasSessionRequest(sessionId, alias))
  const payload = expectVariant<{ session: RuntimeSession }>(response, "SessionAliased")
  return normalizeRuntimeSession(payload.session)
}

export async function deleteSessionByRef(
  client: LocalIpcClient,
  sessionRef: string,
  workspace: string,
): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(deleteSessionRequest(sessionRef, workspace))
  const payload = expectVariant<{ session: RuntimeSession }>(response, "SessionDeleted")
  return normalizeRuntimeSession(payload.session)
}

export async function archiveSessionById(client: LocalIpcClient, sessionId: string): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(endSessionRequest(sessionId))
  const payload = expectVariant<{ session: RuntimeSession }>(response, "SessionEnded")
  return normalizeRuntimeSession(payload.session)
}

export async function detachSessionAttachment(client: LocalIpcClient, attachmentId: string): Promise<void> {
  await client.send<Record<string, unknown>>(detachFromSessionRequest(attachmentId))
}

export async function attachToSession(
  client: LocalIpcClient,
  sessionId: string,
  clientId: string,
): Promise<RuntimeAttachment> {
  const response = await client.send<Record<string, unknown>>(attachToSessionRequest(sessionId, clientId))
  const payload = expectVariant<{ attachment: RuntimeAttachment }>(response, "SessionAttached")
  return payload.attachment
}

export async function getSessionState(client: LocalIpcClient, sessionId: string): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(getSessionStateRequest(sessionId))
  const payload = expectVariant<{
    session: RuntimeSession
    agent_activity?: RuntimeSession["agent_activity"] | null
    agent_activity_revision?: number | null
    room_workflows?: import("@chariox/kernel-client/kernel-types").RoomWorkflowInventory
    processes: import("@chariox/kernel-client/kernel-events").SessionProcess[]
    jobs?: import("@chariox/kernel-client/kernel-events").JobView[]
  }>(response, "SessionState")
  return normalizeRoomState({ ...payload, session: { ...payload.session, processes: payload.processes, jobs: payload.jobs ?? [], room_workflows: payload.room_workflows, room_workflows_fresh: true } })
}

export async function updateMetaagentTask(
  client: LocalIpcClient,
  sessionId: string,
  metaagentId: string,
  updates: { taskMarkdown?: string | null; planMarkdown?: string | null },
): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(
    updateMetaagentTaskRequest(sessionId, metaagentId, updates),
  )
  const payload = expectVariant<{ session: RuntimeSession }>(response, "MetaagentTaskUpdated")
  return normalizeRuntimeSession(payload.session)
}

export async function pauseMetaagentTask(
  client: LocalIpcClient,
  sessionId: string,
  metaagentId: string,
): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(pauseMetaagentTaskRequest(sessionId, metaagentId))
  const payload = expectVariant<{ session: RuntimeSession }>(response, "MetaagentTaskUpdated")
  return normalizeRuntimeSession(payload.session)
}

export async function resumeMetaagentTask(
  client: LocalIpcClient,
  sessionId: string,
  metaagentId: string,
): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(resumeMetaagentTaskRequest(sessionId, metaagentId))
  const payload = expectVariant<{ session: RuntimeSession }>(response, "MetaagentTaskUpdated")
  return normalizeRuntimeSession(payload.session)
}

export async function abortMetaagentTask(
  client: LocalIpcClient,
  sessionId: string,
  metaagentId: string,
  reason?: string | null,
): Promise<RuntimeSession> {
  const response = await client.send<Record<string, unknown>>(abortMetaagentTaskRequest(sessionId, metaagentId, reason))
  const payload = expectVariant<{ session: RuntimeSession }>(response, "MetaagentTaskUpdated")
  return normalizeRuntimeSession(payload.session)
}
