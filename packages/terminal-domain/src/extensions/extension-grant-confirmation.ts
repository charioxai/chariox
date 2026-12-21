// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ExtensionKind } from "@chariox/kernel-transport/extension-requests"

export type ExtensionGrantConfirmation = {
  readonly kind: ExtensionKind
  readonly name: string
  readonly agentRef: string
}

export function activeHomeProxyGrantNeedsConfirmation(
  kind: ExtensionKind,
  action: "grant" | "revoke",
  remoteExecution: Record<string, unknown> | null | undefined,
): boolean {
  return action === "grant" && isRemoteExecution(remoteExecution)
}

export function extensionGrantConfirmation(
  kind: ExtensionKind,
  name: string,
  agentRef: string,
): ExtensionGrantConfirmation {
  return { kind, name, agentRef }
}

export function extensionGrantConfirmationMatches(
  confirmation: ExtensionGrantConfirmation | null,
  kind: ExtensionKind,
  name: string,
  agentRef: string,
): boolean {
  return Boolean(
    confirmation
      && confirmation.kind === kind
      && confirmation.name === name
      && confirmation.agentRef === agentRef,
  )
}

export function activeHomeProxyGrantConfirmationMessage(
  kind: ExtensionKind,
  name: string,
  agentRef: string,
): string {
  return `Confirm exposing ${kind} ${name} to remote agent ${agentRef}; home keeps credentials local and executes calls on this machine.`
}

function isRemoteExecution(remoteExecution: Record<string, unknown> | null | undefined): boolean {
  return Boolean(remoteExecution && remoteExecution.kind !== "local")
}
