// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
type ExtensionGrantAuthorityAgent = {
  readonly remoteExecution?: Record<string, unknown> | null
}

type ExtensionGrantAuthorityContext = {
  readonly agent: ExtensionGrantAuthorityAgent | null
  readonly currentUserId?: string | null
  readonly sessionOwnerUserId?: string | null
}

type ExtensionComposeAuthorityContext = {
  readonly sessionSelected: boolean
  readonly currentUserId?: string | null
  readonly sessionOwnerUserId?: string | null
}

export function extensionComposeLockReason(
  context: ExtensionComposeAuthorityContext,
): string | null {
  if (!context.sessionSelected) {
    return "Select a session before installing or creating extensions."
  }
  const currentUserId = normalizedUserId(context.currentUserId)
  const sessionOwnerUserId = normalizedUserId(context.sessionOwnerUserId)
  if (currentUserId && sessionOwnerUserId && currentUserId !== sessionOwnerUserId) {
    return "Only the home machine owner can install or create extensions for this session."
  }
  return null
}

export function extensionGrantActionLockReason(
  context: ExtensionGrantAuthorityContext,
): string | null {
  if (!context.agent) {
    return "select an agent before changing grants"
  }
  if (!isRemoteExecution(context.agent.remoteExecution)) {
    return null
  }
  const currentUserId = normalizedUserId(context.currentUserId)
  const sessionOwnerUserId = normalizedUserId(context.sessionOwnerUserId)
  if (currentUserId && sessionOwnerUserId && currentUserId !== sessionOwnerUserId) {
    return "Only the home machine owner can grant or revoke extensions for this remote agent."
  }
  return null
}

function normalizedUserId(value: string | null | undefined): string | null {
  const normalized = value?.trim()
  return normalized ? normalized : null
}

function isRemoteExecution(remoteExecution: Record<string, unknown> | null | undefined): boolean {
  return Boolean(remoteExecution && remoteExecution.kind !== "local")
}
