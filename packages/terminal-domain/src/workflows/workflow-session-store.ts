// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  WorkflowCanvasLayoutPatch,
  WorkflowDesignOp,
} from "@chariox/kernel-transport/kernel-requests"
import type {
  RuntimeAgentSummary,
  RuntimeSessionSummary,
  RuntimeWorkflowRunSummary,
  RuntimeWorkflowSummary,
} from "@chariox/kernel-transport/runtime-types"
import {
  workflowSessionWithDesignOp,
  workflowSessionWithLayoutPatches,
} from "./workflow-design-state.js"
import {
  validateMatchingSessionIdIfPresent,
} from "../platform/kernel-response.js"

type WorkflowRunUpdateResult = "changed" | "unchanged" | "missing-session"

const MAX_RETAINED_TERMINAL_WORKFLOW_RUNS = 100

type PendingWorkflowDesignOp = {
  readonly opId: string
  readonly op: WorkflowDesignOp
  readonly sequence: number
}

export class WorkflowSessionStore {
  private readonly sessionsById = new Map<string, RuntimeSessionSummary>()
  private readonly pendingDesignOpsBySessionId = new Map<string, PendingWorkflowDesignOp[]>()
  private readonly removedWorkflowIdsBySessionId = new Map<string, Set<string>>()
  private readonly refreshesBySessionId = new Map<string, Promise<void>>()
  private nextPendingSequence = 0

  constructor(private readonly publicSessions: () => readonly RuntimeSessionSummary[]) {}

  hasPrivateSession(sessionId: string): boolean {
    return this.sessionsById.has(sessionId)
  }

  refreshPromise(sessionId: string): Promise<void> | null {
    return this.refreshesBySessionId.get(sessionId) ?? null
  }

  trackRefresh(sessionId: string, promise: Promise<void>): Promise<void> {
    let tracked: Promise<void>
    tracked = promise.finally(() => {
      if (this.refreshesBySessionId.get(sessionId) === tracked) {
        this.refreshesBySessionId.delete(sessionId)
      }
    })
    this.refreshesBySessionId.set(sessionId, tracked)
    return tracked
  }

  routeSessions(): readonly RuntimeSessionSummary[] {
    const canonicalSessions = this.canonicalRouteSessions()
      .map((session) => this.withoutRemovedWorkflows(session))
    if (this.pendingDesignOpsBySessionId.size === 0) {
      return canonicalSessions
    }
    const projected = canonicalSessions.map((session) => this.projectPendingDesignOps(session))
    for (const [sessionId, pendingOps] of this.pendingDesignOpsBySessionId) {
      if (pendingOps.length === 0 || projected.some((candidate) => candidate.id === sessionId)) {
        continue
      }
      const session = this.baseSession(sessionId)
      if (session) {
        projected.push(this.projectPendingDesignOps(session))
      }
    }
    return projected
  }

  private canonicalRouteSessions(): RuntimeSessionSummary[] {
    const sessions = dedupeWorkflowRouteSessions(this.publicSessions())
    if (this.sessionsById.size === 0) {
      return sessions
    }
    const merged = sessions.map((session) => {
      const privateSession = this.sessionsById.get(session.id)
      return privateSession ? mergeWorkflowRouteSession(session, privateSession) : session
    })
    for (const session of this.sessionsById.values()) {
      if (!merged.some((candidate) => candidate.id === session.id)) {
        merged.push(session)
      }
    }
    return merged
  }

  findRouteSession(sessionId: string): RuntimeSessionSummary | null {
    return this.routeSessions().find((candidate) => candidate.id === sessionId) ?? null
  }

  setSession(session: RuntimeSessionSummary): void {
    this.sessionsById.set(session.id, session)
  }

  // A12: compact authenticated task revisions.
  applyAgentTask(sessionId: string, task: Record<string, unknown>): boolean {
    const session = this.baseSession(sessionId)
    if (!session || task.room_id !== sessionId || typeof task.work_id !== "string"
      || !Number.isSafeInteger(task.revision) || Number(task.revision) < 1
      || !session.agents?.some(agent => agent.id === task.agent_id)) return false
    const tasks = session.agent_work ?? []
    const current = tasks.find(t => t.work_id === task.work_id)
    if (current && current.revision >= Number(task.revision)) return false
    const next = task as unknown as NonNullable<RuntimeSessionSummary["agent_work"]>[number]
    this.sessionsById.set(sessionId, { ...session, agent_work: current
      ? tasks.map(t => t.work_id === next.work_id ? next : t) : [...tasks, next] })
    return true
  }

  applyDesignOp(sessionId: string, op: WorkflowDesignOp): boolean {
    const previous = this.findRouteSession(sessionId)
    const session = this.baseSession(sessionId)
    if (!session) {
      return false
    }
    this.recordWorkflowMembershipOp(sessionId, op)
    this.sessionsById.set(sessionId, workflowSessionWithDesignOp(session, op))
    return workflowRouteSessionDigest(previous) !== workflowRouteSessionDigest(this.findRouteSession(sessionId))
  }

  addPendingDesignOp(sessionId: string, opId: string, op: WorkflowDesignOp): boolean {
    const previous = this.findRouteSession(sessionId)
    if (!previous && !this.baseSession(sessionId)) {
      return false
    }
    const current = this.pendingDesignOpsBySessionId.get(sessionId) ?? []
    const coalesceKey = workflowDesignOpCoalesceKey(op)
    const next = coalesceKey
      ? current.filter((pending) => workflowDesignOpCoalesceKey(pending.op) !== coalesceKey)
      : [...current]
    next.push({
      opId,
      op,
      sequence: ++this.nextPendingSequence,
    })
    this.pendingDesignOpsBySessionId.set(sessionId, next)
    return workflowRouteSessionDigest(previous) !== workflowRouteSessionDigest(this.findRouteSession(sessionId))
  }

  applyAcceptedDesignOp(sessionId: string, opId: string, session: RuntimeSessionSummary): boolean {
    const previous = this.findRouteSession(sessionId)
    validateMatchingSessionIdIfPresent(session, sessionId, "workflow response")
    const acceptedOp = this.pendingDesignOpsBySessionId.get(sessionId)
      ?.find((pending) => pending.opId === opId)?.op
    if (acceptedOp) {
      this.recordWorkflowMembershipOp(sessionId, acceptedOp)
    }
    this.replaceSessionPreservingObservedRuns(session)
    this.removePendingDesignOp(session.id, opId)
    return workflowRouteSessionDigest(previous) !== workflowRouteSessionDigest(this.findRouteSession(session.id))
  }

  rejectPendingDesignOp(sessionId: string, opId: string): boolean {
    const previous = this.findRouteSession(sessionId)
    const removed = this.removePendingDesignOp(sessionId, opId)
    return removed && workflowRouteSessionDigest(previous) !== workflowRouteSessionDigest(this.findRouteSession(sessionId))
  }

  applyLayoutPatches(
    sessionId: string,
    workflowId: string,
    patches: readonly WorkflowCanvasLayoutPatch[],
  ): boolean {
    const previous = this.findRouteSession(sessionId)
    const session = this.baseSession(sessionId)
    if (!session) {
      return false
    }
    this.sessionsById.set(sessionId, workflowSessionWithLayoutPatches(session, workflowId, patches))
    return workflowRouteSessionDigest(previous) !== workflowRouteSessionDigest(this.findRouteSession(sessionId))
  }

  applyKernelResponse(response: Record<string, unknown>, expectedSessionId: string): boolean {
    const session = workflowKernelResponseSession(response)
    if (!session) {
      return false
    }
    const previous = this.findRouteSession(session.id)
    validateMatchingSessionIdIfPresent(session, expectedSessionId, "workflow response")
    this.replaceSessionPreservingObservedRuns(session)
    return workflowRouteSessionDigest(previous) !== workflowRouteSessionDigest(this.findRouteSession(session.id))
  }

  applyAgentSnapshot(
    sessionId: string,
    snapshot: {
      readonly focused_agent_id?: string | null
      readonly agents: readonly Record<string, unknown>[]
    },
  ): boolean {
    const previousProjected = this.findRouteSession(sessionId)
    const previous = this.baseSession(sessionId)
    if (!previous || !previousProjected) {
      return false
    }
    const nextAgents = mergeWorkflowRouteAgents(previous.agents, snapshot.agents as RuntimeAgentSummary[])
    this.sessionsById.set(sessionId, {
      ...previous,
      ...(snapshot.focused_agent_id !== undefined ? { focused_agent_id: snapshot.focused_agent_id } : {}),
      agents: nextAgents ?? previous.agents,
    })
    return workflowRouteSessionDigest(previousProjected) !== workflowRouteSessionDigest(this.findRouteSession(sessionId))
  }

  applyRuntimeInteractions(
    sessionId: string,
    activeInteractions: readonly Record<string, unknown>[],
  ): boolean {
    const previousProjected = this.findRouteSession(sessionId)
    const previous = this.baseSession(sessionId)
    if (!previous || !previousProjected) {
      return false
    }
    const nextSession = {
      ...previous,
      active_interactions: [...activeInteractions],
    } as RuntimeSessionSummary
    this.sessionsById.set(sessionId, nextSession)
    return workflowRouteSessionDigest(previousProjected) !== workflowRouteSessionDigest(this.findRouteSession(sessionId))
  }

  applySessionState(sessionId: string, nextSession: RuntimeSessionSummary): boolean {
    const previous = this.findRouteSession(sessionId)
    this.replaceSessionPreservingObservedRuns(nextSession)
    return workflowRouteSessionDigest(previous) !== workflowRouteSessionDigest(this.findRouteSession(sessionId))
  }

  applyWorkflowRuns(
    sessionId: string,
    workflowRuns: RuntimeSessionSummary["workflow_runs"],
  ): WorkflowRunUpdateResult {
    const previousProjected = this.findRouteSession(sessionId)
    const previous = this.baseSession(sessionId)
    if (!previous) {
      return "missing-session"
    }
    const nextSession = {
      ...previous,
      workflow_runs: boundedWorkflowRuns(workflowRuns ?? []),
    }
    this.sessionsById.set(sessionId, nextSession)
    const changed = workflowRouteSessionDigest(previousProjected) !== workflowRouteSessionDigest(this.findRouteSession(sessionId))
    return changed ? "changed" : "unchanged"
  }

  /** `activeRunIds` are the runs the kernel listed as active before this history was read: only those may leave an ended state. */
  mergeWorkflowRunHistory(
    sessionId: string,
    workflowRuns: readonly RuntimeWorkflowRunSummary[],
    activeRunIds: ReadonlySet<string> | null = null,
  ): WorkflowRunUpdateResult {
    const previous = this.baseSession(sessionId)
    if (!previous) {
      return "missing-session"
    }
    const merged = new Map((previous.workflow_runs ?? []).map((run) => [run.id, run]))
    for (const run of workflowRuns) {
      const existing = merged.get(run.id)
      if (existing && workflowRunIsTerminal(existing) && !workflowRunIsTerminal(run) && !activeRunIds?.has(run.id)) continue
      merged.set(run.id, run)
    }
    return this.applyWorkflowRuns(sessionId, [...merged.values()])
  }

  /** `resumed` is true only for the kernel's own answer to a resume, the one way an ended run becomes active again. */
  applyWorkflowRun(
    sessionId: string,
    workflowRun: RuntimeWorkflowRunSummary,
    resumed = false,
  ): WorkflowRunUpdateResult {
    const previous = this.sessionsById.get(sessionId) ?? this.findRouteSession(sessionId)
    if (!previous) {
      return "missing-session"
    }
    const runs = [...(previous.workflow_runs ?? [])]
    const existingIndex = runs.findIndex((run) => run.id === workflowRun.id)
    if (existingIndex >= 0) {
      // An event can arrive late from another attachment and must not turn Stopped back into Running.
      if (!resumed && workflowRunIsTerminal(runs[existingIndex]!) && !workflowRunIsTerminal(workflowRun)) {
        return "unchanged"
      }
      runs[existingIndex] = workflowRun
    } else {
      runs.push(workflowRun)
    }
    return this.applyWorkflowRuns(sessionId, runs)
  }

  private baseSession(sessionId: string): RuntimeSessionSummary | null {
    return this.sessionsById.get(sessionId)
      ?? this.canonicalRouteSessions().find((candidate) => candidate.id === sessionId)
      ?? null
  }

  private replaceSessionPreservingObservedRuns(nextSession: RuntimeSessionSummary): void {
    const previous = this.baseSession(nextSession.id)
    if (!previous) {
      this.sessionsById.set(nextSession.id, nextSession)
      return
    }
    const incomingRuns = [...(nextSession.workflow_runs ?? previous.workflow_runs ?? [])]
    const incomingIds = new Set(incomingRuns.map((run) => run.id))
    const retainedRuns = (previous.workflow_runs ?? [])
      .filter((run) => workflowRunIsTerminal(run) && !incomingIds.has(run.id))
      .sort(compareWorkflowRunsNewestFirst)
      .slice(0, MAX_RETAINED_TERMINAL_WORKFLOW_RUNS)
    // Durable task membership is positive evidence. A delayed snapshot's omission
    // is not a removal; cancellation arrives as a newer task revision.
    const tasks = new Map((nextSession.agent_work ?? []).map(task => [task.work_id, task]))
    for (const observed of previous.agent_work ?? []) {
      const incoming = tasks.get(observed.work_id)
      if (!incoming || observed.revision > incoming.revision) tasks.set(observed.work_id, observed)
    }
    const activeInteractions = sessionActiveInteractions(nextSession) ?? sessionActiveInteractions(previous)
    this.sessionsById.set(nextSession.id, {
      ...nextSession,
      agents: nextSession.agents ?? previous.agents,
      ...(activeInteractions ? { active_interactions: activeInteractions } : {}),
      workflows: nextSession.workflows ?? previous.workflows,
      workflow_runs: [...incomingRuns, ...retainedRuns],
      agent_work: [...tasks.values()],
    } as RuntimeSessionSummary)
  }

  private projectPendingDesignOps(session: RuntimeSessionSummary): RuntimeSessionSummary {
    const pendingOps = this.pendingDesignOpsBySessionId.get(session.id)
    if (!pendingOps?.length) {
      return session
    }
    return [...pendingOps]
      .sort((left, right) => left.sequence - right.sequence)
      .reduce((current, pending) => workflowSessionWithDesignOp(current, pending.op), session)
  }

  private removePendingDesignOp(sessionId: string, opId: string): boolean {
    const pendingOps = this.pendingDesignOpsBySessionId.get(sessionId)
    if (!pendingOps?.length) {
      return false
    }
    const next = pendingOps.filter((pending) => pending.opId !== opId)
    if (next.length === pendingOps.length) {
      return false
    }
    if (next.length === 0) {
      this.pendingDesignOpsBySessionId.delete(sessionId)
    } else {
      this.pendingDesignOpsBySessionId.set(sessionId, next)
    }
    return true
  }

  private recordWorkflowMembershipOp(sessionId: string, op: WorkflowDesignOp): void {
    if (op.kind === "workflow_remove") {
      const removed = this.removedWorkflowIdsBySessionId.get(sessionId) ?? new Set<string>()
      removed.add(op.workflow_id)
      this.removedWorkflowIdsBySessionId.set(sessionId, removed)
      return
    }
    if (op.kind !== "workflow_create") {
      return
    }
    const removed = this.removedWorkflowIdsBySessionId.get(sessionId)
    removed?.delete(op.workflow.id)
    if (removed?.size === 0) {
      this.removedWorkflowIdsBySessionId.delete(sessionId)
    }
  }

  private withoutRemovedWorkflows(session: RuntimeSessionSummary): RuntimeSessionSummary {
    const removed = this.removedWorkflowIdsBySessionId.get(session.id)
    if (!removed?.size) {
      return session
    }
    return {
      ...session,
      workflows: session.workflows?.filter((workflow) => !removed.has(workflow.id)) ?? session.workflows,
      workflow_runs: session.workflow_runs?.filter((run) => !run.workflow_id || !removed.has(run.workflow_id)) ?? session.workflow_runs,
      workflow_prompt_queues: session.workflow_prompt_queues?.filter((queue) => !queue.workflow_id || !removed.has(queue.workflow_id)) ?? session.workflow_prompt_queues,
      workflow_queued_prompts: session.workflow_queued_prompts?.filter((prompt) => !prompt.workflow_id || !removed.has(prompt.workflow_id)) ?? session.workflow_queued_prompts,
    }
  }
}

function workflowDesignOpCoalesceKey(op: WorkflowDesignOp): string | null {
  if (op.kind === "node_move") {
    return `node_move:${op.workflow_id}:${op.node_id}`
  }
  if (op.kind === "endpoint_move") {
    return `endpoint_move:${op.workflow_id}:${op.endpoint_id}`
  }
  return null
}

export function dedupeWorkflowRouteSessions(
  sessions: readonly RuntimeSessionSummary[],
): RuntimeSessionSummary[] {
  const sessionsById = new Map<string, RuntimeSessionSummary>()
  for (const session of sessions) {
    const existing = sessionsById.get(session.id)
    sessionsById.set(session.id, existing ? mergeWorkflowRouteSession(existing, session) : session)
  }
  return [...sessionsById.values()]
}

export function workflowKernelResponseSession(response: Record<string, unknown>): RuntimeSessionSummary | null {
  for (const payload of Object.values(response)) {
    if (!payload || typeof payload !== "object") {
      continue
    }
    const session = (payload as { readonly session?: unknown }).session
    if (
      session
      && typeof session === "object"
      && typeof (session as { readonly id?: unknown }).id === "string"
      && (session as { readonly id: string }).id.trim()
    ) {
      return session as RuntimeSessionSummary
    }
  }
  return null
}

export function mergeWorkflowRouteSession(
  publicSession: RuntimeSessionSummary,
  privateSession: RuntimeSessionSummary,
): RuntimeSessionSummary {
  const activeInteractions = sessionActiveInteractions(privateSession) ?? sessionActiveInteractions(publicSession)
  const merged = {
    ...privateSession,
    ...publicSession,
    agents: mergeWorkflowRouteAgents(publicSession.agents, privateSession.agents),
    workflow_runs: privateSession.workflow_runs ?? publicSession.workflow_runs,
    workflow_runtime_instances: privateSession.workflow_runtime_instances ?? publicSession.workflow_runtime_instances,
    workflow_prompt_queues: privateSession.workflow_prompt_queues ?? publicSession.workflow_prompt_queues,
    workflow_queued_prompts: privateSession.workflow_queued_prompts ?? publicSession.workflow_queued_prompts,
    agent_work: privateSession.agent_work ?? publicSession.agent_work,
    queued_metaagent_tasks: privateSession.queued_metaagent_tasks ?? publicSession.queued_metaagent_tasks,
    agent_prompt_schedules: privateSession.agent_prompt_schedules ?? publicSession.agent_prompt_schedules,
    workflow_publications: privateSession.workflow_publications ?? publicSession.workflow_publications,
    workflows: mergeWorkflowRouteWorkflows(publicSession.workflows, privateSession.workflows),
  } as RuntimeSessionSummary & Record<string, unknown>
  if (activeInteractions) {
    merged.active_interactions = activeInteractions
  } else {
    delete merged.active_interactions
  }
  return merged
}

function mergeWorkflowRouteWorkflows(
  publicWorkflows: readonly RuntimeWorkflowSummary[] | null | undefined,
  privateWorkflows: readonly RuntimeWorkflowSummary[] | null | undefined,
): readonly RuntimeWorkflowSummary[] | null | undefined {
  if (!publicWorkflows) {
    return privateWorkflows
  }
  if (!privateWorkflows) {
    return publicWorkflows
  }
  const privateById = new Map(privateWorkflows.map((workflow) => [workflow.id, workflow]))
  const merged = publicWorkflows.map((workflow) => {
    const privateWorkflow = privateById.get(workflow.id)
    if (!privateWorkflow) {
      return workflow
    }
    privateById.delete(workflow.id)
    return mergeWorkflowRouteWorkflow(workflow, privateWorkflow)
  })
  return [...merged, ...privateById.values()]
}

function mergeWorkflowRouteWorkflow(
  publicWorkflow: RuntimeWorkflowSummary,
  privateWorkflow: RuntimeWorkflowSummary,
): RuntimeWorkflowSummary {
  const privateNodes = new Map((privateWorkflow.nodes ?? []).map((node) => [node.id, node]))
  const publicRevision = typeof publicWorkflow.revision === "number" ? publicWorkflow.revision : null
  const privateRevision = typeof privateWorkflow.revision === "number" ? privateWorkflow.revision : null
  const nextRevision = publicRevision !== null && privateRevision !== null
    ? Math.max(publicRevision, privateRevision)
    : publicRevision ?? privateRevision ?? null
  const authoritativeWorkflow = privateRevision !== null && (publicRevision === null || privateRevision >= publicRevision)
    ? privateWorkflow
    : publicWorkflow
  const supplementalWorkflow = authoritativeWorkflow === privateWorkflow ? publicWorkflow : privateWorkflow
  const publicLayoutRevision = typeof publicWorkflow.canvas_layout?.revision === "number" ? publicWorkflow.canvas_layout.revision : null
  const privateLayoutRevision = typeof privateWorkflow.canvas_layout?.revision === "number" ? privateWorkflow.canvas_layout.revision : null
  const canvasLayout = publicLayoutRevision !== null && privateLayoutRevision !== null
    ? publicLayoutRevision >= privateLayoutRevision ? publicWorkflow.canvas_layout : privateWorkflow.canvas_layout
    : publicWorkflow.canvas_layout ?? privateWorkflow.canvas_layout
  return {
    ...supplementalWorkflow,
    ...authoritativeWorkflow,
    ...(nextRevision !== null ? { revision: nextRevision } : {}),
    canvas_layout: canvasLayout,
    nodes: (authoritativeWorkflow.nodes ?? supplementalWorkflow.nodes ?? []).map((node) => {
      const privateNode = privateNodes.get(node.id)
      return privateNode
        ? { ...node, ...privateNode }
        : node
    }),
  }
}

function mergeWorkflowRouteAgents(
  publicAgents: readonly RuntimeAgentSummary[] | null | undefined,
  privateAgents: readonly RuntimeAgentSummary[] | null | undefined,
): readonly RuntimeAgentSummary[] | null | undefined {
  if (!publicAgents) {
    return privateAgents
  }
  if (!privateAgents) {
    return publicAgents
  }
  const privateById = new Map(privateAgents.map((agent) => [agent.id, agent]))
  const merged = publicAgents.map((agent) => {
    const privateAgent = privateById.get(agent.id)
    if (!privateAgent) {
      return agent
    }
    privateById.delete(agent.id)
    return {
      ...privateAgent,
      ...agent,
      role: agent.role ?? privateAgent.role ?? null,
      extension_grants: privateAgent.extension_grants ?? agent.extension_grants ?? null,
    }
  })
  return [...merged, ...privateById.values()]
}

function workflowRunIsTerminal(run: RuntimeWorkflowRunSummary): boolean {
  const status = run.status?.toLowerCase()
  return status === "completed" || status === "failed" || status === "stopped" || status === "cancelled"
}

function boundedWorkflowRuns(
  workflowRuns: readonly RuntimeWorkflowRunSummary[],
): readonly RuntimeWorkflowRunSummary[] {
  const retainedTerminalIds = new Set(
    workflowRuns
      .filter(workflowRunIsTerminal)
      .sort(compareWorkflowRunsNewestFirst)
      .slice(0, MAX_RETAINED_TERMINAL_WORKFLOW_RUNS)
      .map((run) => run.id),
  )
  return workflowRuns.filter((run) => !workflowRunIsTerminal(run) || retainedTerminalIds.has(run.id))
}

function compareWorkflowRunsNewestFirst(
  left: RuntimeWorkflowRunSummary,
  right: RuntimeWorkflowRunSummary,
): number {
  const leftAt = left.completed_at_ms ?? left.started_at_ms ?? left.created_at_ms ?? 0
  const rightAt = right.completed_at_ms ?? right.started_at_ms ?? right.created_at_ms ?? 0
  return rightAt - leftAt || left.id.localeCompare(right.id)
}

export function workflowRouteSessionDigest(session: RuntimeSessionSummary | null | undefined): string {
  if (!session) {
    return ""
  }
  return JSON.stringify({
    agents: session.agents ?? [],
    focused_agent_id: sessionFocusedAgentId(session),
    workflows: session.workflows ?? [],
    workflow_runs: session.workflow_runs ?? [],
    workflow_runtime_instances: session.workflow_runtime_instances ?? [],
    workflow_prompt_queues: session.workflow_prompt_queues ?? [],
    workflow_queued_prompts: session.workflow_queued_prompts ?? [],
    agent_work: session.agent_work ?? [],
    queued_metaagent_tasks: session.queued_metaagent_tasks ?? [],
    agent_prompt_schedules: session.agent_prompt_schedules ?? [],
    workflow_publications: session.workflow_publications ?? [],
    active_interactions: sessionActiveInteractions(session) ?? [],
    activity: session.activity ?? null,
  })
}

function sessionActiveInteractions(session: RuntimeSessionSummary): readonly Record<string, unknown>[] | undefined {
  const activeInteractions = (session as Record<string, unknown>).active_interactions
  return Array.isArray(activeInteractions)
    ? activeInteractions as readonly Record<string, unknown>[]
    : undefined
}

function sessionFocusedAgentId(session: RuntimeSessionSummary): string | null {
  const focusedAgentId = (session as Record<string, unknown>).focused_agent_id
  return typeof focusedAgentId === "string" ? focusedAgentId : null
}
