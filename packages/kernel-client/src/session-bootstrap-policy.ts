export type AttachableSessionInput = {
  id: string
  workspace_id?: string | null
  worktree_id: string
  status: string
  created_at_ms?: number | null
}

export type SessionBootstrapDecision =
  | { action: "create" }
  | { action: "resolve"; sessionRef: string }
  | { action: "attach_existing"; sessionId: string }
  | { action: "none" }

function finiteCreatedAtMs(value: number | null | undefined): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0
}

export function selectAttachableSession<T extends AttachableSessionInput>(
  sessions: readonly T[],
  workspace: string,
  worktree: string,
): T | null {
  if (!Array.isArray(sessions)) {
    return null
  }
  return sessions
    .filter((session) => session && session.workspace_id === workspace && session.worktree_id === worktree && session.status !== "Ended")
    .slice()
    .sort((left, right) => finiteCreatedAtMs(right.created_at_ms) - finiteCreatedAtMs(left.created_at_ms))[0] ?? null
}

export function decideBootstrapAction(
  options: { createSession?: boolean; sessionId?: string | null | undefined },
  sessions: readonly AttachableSessionInput[],
  workspace: string,
  worktree: string,
): SessionBootstrapDecision {
  if (options.createSession) {
    return { action: "create" }
  }
  const sessionId = typeof options.sessionId === "string" ? options.sessionId.trim() : ""
  if (sessionId) {
    return { action: "resolve", sessionRef: sessionId }
  }
  const existing = selectAttachableSession(sessions, workspace, worktree)
  if (existing) {
    return { action: "none" }
  }
  return { action: "none" }
}
