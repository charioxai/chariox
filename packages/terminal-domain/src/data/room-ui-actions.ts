// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel RPC helpers for Room UI actions (remote job policy, agent extensions).
// Kept in its own module so the lazy UI-surface chunk deep-imports it without adding bytes to the initial bundle
// and without letting views call navigator.requestKernel directly.
import { grantAgentExtensionRequest, revokeAgentExtensionRequest, type ExtensionKind } from "@chariox/kernel-transport/extension-requests"
import {
  readRemoteJobPolicy,
  type KernelId,
  type Navigator,
  type OffloadPolicy,
  type RemoteJobScope,
} from "../index.js"

export async function setRoomRemoteJobPolicy(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  scope: RemoteJobScope,
  policy: OffloadPolicy | null,
): Promise<{ readonly changed: true; readonly effective: OffloadPolicy } | { readonly changed: false; readonly reason: string }> {
  try {
    const params = {
      session_id: scope.sessionId,
      ...(scope.agentId ? { agent_id: scope.agentId } : {}),
      ...(scope.project ? { project: true } : {}),
      policy,
    }
    const reply = await navigator.requestKernel(kernelId, { SetRemoteJobPolicy: params })
    const value = readRemoteJobPolicy((reply.RemoteJobPolicy as { result?: unknown } | undefined)?.result)
    if (!value) return { changed: false, reason: "The kernel did not confirm the remote job setting." }
    return { changed: true, effective: value.effective_policy }
  } catch (error) {
    return { changed: false, reason: error instanceof Error ? error.message : String(error) }
  }
}

export async function setRoomAgentExtension(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  agentRef: string,
  kind: ExtensionKind,
  name: string,
  granted: boolean,
): Promise<{ readonly changed: true } | { readonly changed: false; readonly reason: string }> {
  try {
    const state = await navigator.requestKernel(kernelId, { GetSessionState: { session_id: sessionId } })
    const session = (state.SessionState as { session?: { workspace_id?: string }; workspace_id?: string } | undefined)
    const workspaceId = session?.session?.workspace_id ?? session?.workspace_id ?? ""
    if (!workspaceId) return { changed: false, reason: "The kernel names no workspace for this Room, so its extensions cannot be changed." }
    const request = granted
      ? grantAgentExtensionRequest(workspaceId, agentRef, { kind, name })
      : revokeAgentExtensionRequest(agentRef, kind, name)
    const reply = await navigator.requestKernel(kernelId, request)
    const ok = granted ? "AgentExtensionGranted" in reply : "AgentExtensionRevoked" in reply
    if (!ok) return { changed: false, reason: `The kernel did not confirm ${granted ? "granting" : "revoking"} ${kind} "${name}".` }
    return { changed: true }
  } catch (error) {
    return { changed: false, reason: error instanceof Error ? error.message : String(error) }
  }
}
