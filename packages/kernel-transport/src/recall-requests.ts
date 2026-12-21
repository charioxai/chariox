// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type RecallEvent = {
  readonly event_id: string
  readonly sequence: number
  readonly timestamp_ms: number
  readonly workspace_id?: string | null
  readonly session_id?: string | null
  readonly agent_id?: string | null
  readonly agent_alias?: string | null
  readonly provider?: string | null
  readonly model?: string | null
  readonly turn_id?: string | null
  readonly prompt_id?: string | null
  readonly provider_run_id?: string | null
  readonly provider_session_id?: string | null
  readonly workflow_id?: string | null
  readonly workflow_run_id?: string | null
  readonly workflow_node_id?: string | null
  readonly machine_id?: string | null
  readonly repo_root?: string | null
  readonly worktree_path?: string | null
  readonly kind: string
  readonly role?: string | null
  readonly content?: string | null
  readonly content_ref?: string | null
  readonly metadata?: Record<string, unknown>
  readonly candidate_agent_ids?: string[]
  readonly candidate_prompt_ids?: string[]
  readonly candidate_turn_ids?: string[]
  readonly attribution_confidence?: string | null
  readonly caused_by_event_id?: string | null
}

export type SemanticRecallMatch = {
  readonly event: RecallEvent
  readonly score_millis?: number | null
  readonly chunk_index?: number | null
  readonly chunk_text?: string | null
  readonly reason?: string | null
}

export type SemanticSearchRecallMode = "knn" | "agent"

export type RecallSearchFilters = {
  readonly sessionId?: string | null
  readonly agentId?: string | null
  readonly provider?: string | null
  readonly model?: string | null
  readonly kind?: string | null
  readonly afterSequence?: number | null
  readonly beforeSequence?: number | null
  readonly limit?: number | null
}

export function queryRecallRequest(filters: RecallSearchFilters & { readonly text?: string | null } = {}) {
  return {
    QueryRecall: {
      session_id: filters.sessionId ?? null,
      agent_id: filters.agentId ?? null,
      provider: filters.provider ?? null,
      model: filters.model ?? null,
      workflow_id: null,
      machine_id: null,
      repo_root: null,
      worktree_path: null,
      kind: filters.kind ?? null,
      text: filters.text ?? null,
      after_sequence: filters.afterSequence ?? null,
      before_sequence: filters.beforeSequence ?? null,
      limit: filters.limit ?? null,
    },
  }
}

export function searchRecallRequest(query: string, filters: RecallSearchFilters = {}) {
  return {
    SearchRecall: {
      query,
      session_id: filters.sessionId ?? null,
      agent_id: filters.agentId ?? null,
      provider: filters.provider ?? null,
      model: filters.model ?? null,
      workflow_id: null,
      machine_id: null,
      repo_root: null,
      worktree_path: null,
      kind: filters.kind ?? null,
      after_sequence: filters.afterSequence ?? null,
      limit: filters.limit ?? null,
    },
  }
}

export function semanticSearchRecallRequest(
  query: string,
  filters: RecallSearchFilters & { mode?: SemanticSearchRecallMode | null; cursor?: string | null } = {},
) {
  return {
    SemanticSearchRecall: {
      query,
      mode: filters.mode ?? null,
      session_id: filters.sessionId ?? null,
      agent_id: filters.agentId ?? null,
      provider: filters.provider ?? null,
      model: filters.model ?? null,
      workflow_id: null,
      machine_id: null,
      repo_root: null,
      worktree_path: null,
      kind: filters.kind ?? null,
      cursor: filters.cursor ?? null,
      limit: filters.limit ?? null,
    },
  }
}
