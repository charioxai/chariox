// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  type WorkspaceLiveSyncModeRequestInput,
  workspaceLiveSyncModeProtocolValue,
} from "./workspace-live-sync-mode.js"

export type SessionAgentDefaults = {
  readonly provider: string
  readonly model?: string | null
  readonly effort?: string | null
  readonly account_profile?: string | null
  readonly execution_mode?: "build" | "plan" | null
  readonly permission_level?: "required" | "yolo" | null
}

export function createSessionRequest(
  workspaceId: string,
  worktreeId: string,
  alias?: string,
  agentDefaults?: SessionAgentDefaults,
  sliceRef?: string | null,
  workspaceLiveSyncMode?: WorkspaceLiveSyncModeRequestInput | null,
  initialAgentExecutionKernelRef?: string | null,
  projectSelection?: { readonly kind: "default" } | { readonly kind: "existing"; readonly project_id: string } | { readonly kind: "new" },
) {
  const normalizedAlias = alias?.trim() ? alias.trim() : null
  return {
    CreateSession: {
      workspace_id: workspaceId,
      worktree_id: worktreeId,
      alias: normalizedAlias,
      ...(agentDefaults ? { agent_defaults: agentDefaults } : {}),
      ...(sliceRef?.trim() ? { slice_ref: sliceRef.trim() } : {}),
      ...(initialAgentExecutionKernelRef?.trim() ? { kernel_ref: initialAgentExecutionKernelRef.trim() } : {}),
      ...(projectSelection && projectSelection.kind !== "default" ? { project_selection: projectSelection } : {}),
      ...(workspaceLiveSyncMode ? { workspace_live_sync_mode: workspaceLiveSyncModeProtocolValue(workspaceLiveSyncMode) } : {}),
    },
  }
}

export function attachToSessionRequest(sessionId: string, clientId: string) {
  return {
    AttachToSession: {
      session_id: sessionId,
      client_id: clientId,
      capability_level: "FullTerminal",
    },
  }
}

// protocol 508 joins a view through the ordinary kernel paths.
export function attachSessionViewRequest(sessionId: string, clientId: string, preferredAgentId: string | null = null) {
  return { AttachSessionView: {
    session_id: sessionId,
    client_id: clientId,
    capability_level: "FullTerminal",
    preferred_agent_id: preferredAgentId,
  } }
}

export function getSessionStateRequest(sessionId: string) {
  return {
    GetSessionState: {
      session_id: sessionId,
    },
  }
}

export function updateMetaagentTaskRequest(
  sessionId: string,
  metaagentId: string,
  updates: {
    readonly taskMarkdown?: string | null
    readonly planMarkdown?: string | null
  },
) {
  return {
    UpdateMetaagentTask: {
      session_id: sessionId,
      metaagent_id: metaagentId,
      ...(updates.taskMarkdown !== undefined ? { task_markdown: updates.taskMarkdown } : {}),
      ...(updates.planMarkdown !== undefined ? { plan_markdown: updates.planMarkdown } : {}),
    },
  }
}

export function pauseMetaagentTaskRequest(sessionId: string, metaagentId: string) {
  return {
    PauseMetaagentTask: {
      session_id: sessionId,
      metaagent_id: metaagentId,
    },
  }
}

export function resumeMetaagentTaskRequest(sessionId: string, metaagentId: string) {
  return {
    ResumeMetaagentTask: {
      session_id: sessionId,
      metaagent_id: metaagentId,
    },
  }
}

export function abortMetaagentTaskRequest(sessionId: string, metaagentId: string, reason?: string | null) {
  return {
    AbortMetaagentTask: {
      session_id: sessionId,
      metaagent_id: metaagentId,
      reason: reason ?? null,
    },
  }
}

export function listSessionMembersRequest(sessionId: string) {
  return {
    ListSessionMembers: {
      session_id: sessionId,
    },
  }
}

export function createSessionInviteRequest(
  sessionId: string,
  expiresInMs: number | null = null,
  maxUses: number | null = 1,
  collaborationLevel: "private" | "transparent" | "full" = "private",
) {
  return {
    CreateSessionInvite: {
      session_id: sessionId,
      expires_in_ms: expiresInMs,
      max_uses: maxUses,
      collaboration_level: collaborationLevel,
    },
  }
}

export function joinSessionInviteRequest(inviteToken: string, userId: string) {
  return {
    JoinSessionInvite: {
      invite_token: inviteToken,
      user_id: userId,
    },
  }
}

export function revokeSessionInviteRequest(sessionId: string, inviteId: string) {
  return {
    RevokeSessionInvite: {
      session_id: sessionId,
      invite_id: inviteId,
    },
  }
}

export function endSessionRequest(sessionId: string) {
  return {
    EndSession: {
      session_id: sessionId,
    },
  }
}

export function deleteSessionRequest(sessionRef: string, workspaceId?: string | null) {
  return {
    DeleteSession: {
      session_ref: sessionRef,
      workspace_id: workspaceId ?? null,
    },
  }
}
