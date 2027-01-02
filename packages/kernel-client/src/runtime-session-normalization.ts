import type {
  AgentPromptState,
  RuntimeSession,
} from "./kernel-types.js"
import { machineApprovalReceipts } from "./machine-approval-receipts.js"

const COMPACT_RECEIPT_TRACKED_FIELDS = [
  "agents",
  "queued_prompts",
  "active_interactions",
  "machine_approval_receipts",
  "agent_work",
  "agent_wakes",
  "workflows",
  "workflow_publications",
  "workflow_runs",
  "workflow_runtime_instances",
  "workflow_prompt_queues",
  "workflow_queued_prompts",
  "workflow_schedules",
  "workflow_consoles",
  "external_provider_imports",
  "prompt_states",
  "agent_activity",
  "agent_activity_revision",
] as const

const compactedSessionOmittedFields = new WeakMap<object, ReadonlySet<string>>()
const compactedSessionPatchedAgents = new WeakMap<object, unknown>()

export function isCompactedSessionReceipt(session: unknown): boolean {
  return Boolean(session && typeof session === "object" && compactedSessionOmittedFields.has(session))
}

export function compactedSessionOmittedFieldSet(session: unknown): ReadonlySet<string> | null {
  return session && typeof session === "object" ? (compactedSessionOmittedFields.get(session) ?? null) : null
}

export function withCompactedReceiptAgent<T extends object, A extends { id: string }>(
  session: T,
  agent: A | null | undefined,
): T {
  if (agent && session && typeof session === "object") {
    const hasAgents = Array.isArray((session as { agents?: unknown }).agents)
    if (compactedSessionOmittedFields.has(session) || !hasAgents) {
      compactedSessionPatchedAgents.set(session, agent)
    }
  }
  return session
}

export function compactedReceiptPatchedAgent<A = unknown>(session: unknown): A | null {
  return session && typeof session === "object"
    ? ((compactedSessionPatchedAgents.get(session) as A | undefined) ?? null)
    : null
}

export function copyCompactedSessionReceiptMeta<T extends object>(source: unknown, target: T): T {
  const omitted = compactedSessionOmittedFieldSet(source)
  if (omitted) {
    compactedSessionOmittedFields.set(target, omitted)
  }
  const patchedAgent = compactedReceiptPatchedAgent(source)
  if (patchedAgent !== null) {
    compactedSessionPatchedAgents.set(target, patchedAgent)
  }
  return target
}

export function normalizeAgentPromptState(
  state: Partial<AgentPromptState> | null | undefined,
): AgentPromptState {
  return {
    active_prompt: state?.active_prompt ?? null,
    queued_prompts: Array.isArray(state?.queued_prompts) ? state.queued_prompts : [],
  }
}

export function normalizeRuntimeSession(session: RuntimeSession): RuntimeSession {
  const inheritedOmitted = compactedSessionOmittedFieldSet(session)
  const isCompactReceipt = inheritedOmitted !== null || !Array.isArray(session.agents)
  const omittedFields = isCompactReceipt
    ? new Set<string>(
      inheritedOmitted
        ?? COMPACT_RECEIPT_TRACKED_FIELDS.filter(
          (field) => (session as unknown as Record<string, unknown>)[field] === undefined,
        ),
    )
    : null
  const { workflow_watchdogs: legacyWorkflowWatchdogs, ...sessionWithoutLegacyWorkflowWatchdogs } = session
  const agentIds = runtimeSessionAgentIds(session)
  const promptStates = isPlainObject(session.prompt_states)
    ? Object.fromEntries(
      Object.entries(session.prompt_states)
        .filter(([agentId]) => agentIds.has(agentId))
        .map(([agentId, state]) => [
          agentId,
          normalizeAgentPromptState(state),
        ]),
    )
    : undefined
  const workflowSchedules = Array.isArray(session.workflow_schedules)
    ? session.workflow_schedules
    : Array.isArray(legacyWorkflowWatchdogs)
      ? legacyWorkflowWatchdogs
      : []

  const normalized: RuntimeSession = {
    ...sessionWithoutLegacyWorkflowWatchdogs,
    agents: Array.isArray(session.agents) ? session.agents : [],
    queued_prompts: Array.isArray(session.queued_prompts) ? session.queued_prompts : [],
    active_interactions: Array.isArray(session.active_interactions) ? session.active_interactions : [],
    machine_approval_receipts: machineApprovalReceipts(session.machine_approval_receipts),
    metaagent_tasks: Array.isArray(session.metaagent_tasks) ? session.metaagent_tasks : [],
    queued_metaagent_tasks: Array.isArray(session.queued_metaagent_tasks) ? session.queued_metaagent_tasks : [],
    agent_work: Array.isArray(session.agent_work) ? session.agent_work : [],
    agent_wakes: Array.isArray(session.agent_wakes) ? session.agent_wakes : [],
    agent_triggers: Array.isArray(session.agent_triggers) ? session.agent_triggers : [],
    trigger_deliveries: Array.isArray(session.trigger_deliveries) ? session.trigger_deliveries : [],
    workflows: Array.isArray(session.workflows) ? session.workflows : [],
    workflow_publications: Array.isArray(session.workflow_publications) ? session.workflow_publications : [],
    workflow_runs: Array.isArray(session.workflow_runs) ? session.workflow_runs : [],
    workflow_prompt_queues: Array.isArray(session.workflow_prompt_queues) ? session.workflow_prompt_queues : [],
    workflow_queued_prompts: Array.isArray(session.workflow_queued_prompts) ? session.workflow_queued_prompts : [],
    workflow_schedules: workflowSchedules,
    workflow_consoles: Array.isArray(session.workflow_consoles) ? session.workflow_consoles : [],
    workspace_links: Array.isArray(session.workspace_links) ? session.workspace_links : [],
    external_provider_imports: Array.isArray(session.external_provider_imports) ? session.external_provider_imports : [],
  }
  if (promptStates) {
    normalized.prompt_states = promptStates
  } else if (normalized.prompt_states !== undefined) {
    delete normalized.prompt_states
  }
  if (isPlainObject(normalized.agent_activity)) {
    normalized.agent_activity = filterRuntimeSessionAgentRecord(normalized.agent_activity, agentIds)
  } else if (normalized.agent_activity !== undefined) {
    delete normalized.agent_activity
  }
  if (omittedFields) {
    compactedSessionOmittedFields.set(normalized, omittedFields)
  }
  return normalized
}

export function normalizeRuntimeSessionWithAgentActivity(payload: {
  session: RuntimeSession
  agent_activity?: RuntimeSession["agent_activity"] | null | undefined
  agent_activity_revision?: number | null | undefined
}): RuntimeSession {
  const normalized = normalizeRuntimeSession(payload.session)
  if (payload.agent_activity === null) {
    const { agent_activity: _agentActivity, agent_activity_revision: _revision, ...withoutProjection } = normalized
    return withoutProjection
  }
  if (payload.agent_activity === undefined) {
    return normalized
  }
  const { agent_activity_revision: _revision, ...withoutRevision } = normalized
  const agentIds = runtimeSessionAgentIds(normalized)
  return {
    ...withoutRevision,
    ...(isPlainObject(payload.agent_activity)
      ? { agent_activity: filterRuntimeSessionAgentRecord(payload.agent_activity, agentIds) }
      : {}),
    ...(typeof payload.agent_activity_revision === "number" && Number.isSafeInteger(payload.agent_activity_revision) && payload.agent_activity_revision >= 0
      ? { agent_activity_revision: payload.agent_activity_revision }
      : {}),
  }
}

export function normalizeRuntimeSessions(sessions: RuntimeSession[]): RuntimeSession[] {
  return Array.isArray(sessions) ? sessions.map((session) => normalizeRuntimeSession(session)) : []
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value)
}

function runtimeSessionAgentIds(session: RuntimeSession): ReadonlySet<string> {
  return new Set((Array.isArray(session.agents) ? session.agents : []).map((agent) => agent.id))
}

function filterRuntimeSessionAgentRecord<T>(
  record: Record<string, T>,
  agentIds: ReadonlySet<string>,
): Record<string, T> {
  return Object.fromEntries(
    Object.entries(record).filter(([agentId]) => agentIds.has(agentId)),
  )
}
