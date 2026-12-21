// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/**
 * The kernel reserves `agent-<number>` and `agent-<32 hex>` for agent identities
 * and names an agent itself when no alias is sent, so the web's default labels
 * of that shape are never sent as aliases.
 */
export function requestableAgentAlias(alias: string | null | undefined): string | null {
  const trimmed = alias?.trim()
  if (!trimmed || /^agent-(?:\d+|[0-9a-f]{32})$/i.test(trimmed)) return null
  return trimmed
}

export function spawnAgentRequest(
  sessionId: string,
  provider: string | null,
  alias?: string | null,
  model?: string | null,
  effort?: string | null,
  executionMode?: "build" | "plan" | null,
  permissionLevel?: "required" | "yolo" | null,
  worktreeId?: string | null,
  kernelRef?: string | null,
  sliceRef?: string | null,
  accountProfile?: string | null,
) {
  return {
    SpawnAgent: {
      session_id: sessionId,
      provider: provider ?? null,
      ...(accountProfile?.trim() ? { account_profile: accountProfile.trim() } : {}),
      alias: requestableAgentAlias(alias),
      model,
      effort: effort?.trim() || null,
      execution_mode: executionMode ?? null,
      permission_level: permissionLevel ?? null,
      worktree_id: worktreeId ?? null,
      kernel_ref: kernelRef?.trim() || null,
      ...(sliceRef?.trim() ? { slice_ref: sliceRef.trim() } : {}),
      worktree_placement: null,
    },
  }
}
