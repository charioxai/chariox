// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Moving an agent's execution to another kernel, and cancelling a move that still waits, exist from protocol 639, where the kernel holds a move that waits for the turn and publishes it on the agent. */
export const AGENT_MOVE_MINIMUM_PROTOCOL_VERSION = 639

export function supportsAgentMove(protocolVersion: number | null | undefined): boolean {
  return typeof protocolVersion === "number" && protocolVersion >= AGENT_MOVE_MINIMUM_PROTOCOL_VERSION
}

/** Only providers whose native session the kernel can checkpoint and resume elsewhere keep their conversation through a move. */
export function agentMoveUnsupportedReason(provider: string): string | null {
  return provider === "codex" ? null : `${provider || "This provider"} cannot move its native session to another machine yet`
}

export function moveAgentToKernelRequest(sessionId: string, agentId: string, kernelId: string) {
  return { MoveAgentToRemote: { session_id: sessionId, agent_ref: agentId, machine_ref: kernelId } }
}

export function moveAgentHomeRequest(sessionId: string, agentId: string) {
  return { MoveAgentToLocal: { session_id: sessionId, agent_ref: agentId } }
}

export function cancelAgentMoveRequest(sessionId: string, agentId: string) {
  return { MoveAgentToLocal: { session_id: sessionId, agent_ref: agentId, abort_pending: true } }
}
