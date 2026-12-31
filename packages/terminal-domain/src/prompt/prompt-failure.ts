// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { AgentRef } from "../prompt-target.js"
import type { KernelConnectivity } from "../navigator/kernels-store.js"
import type { RelayTokenIssuer } from "../platform/kernel-link.js"
import { savingStopped, savingStoppedForGuest } from "../failure/saving-stopped.js"
import { isPromptTooLargeError } from "../failure/plain-kernel-failure.js"

/** Why a request to an agent did not go through: the kernel said no, the kernel cannot be reached, the sign-in or pairing behind the connection ended, the kernel is too old for this client, the browser could not keep the copy a send is recovered from, or the attached files exceeded the request size limit. */
export type PromptFailureCause =
  | { readonly kind: "refused"; readonly reason: string }
  /** Row 2135: the machine can no longer save, so it takes nothing new; its notice in the Notification center says what to do, to its owner and not to a guest. */
  | { readonly kind: "saving-stopped"; readonly guest?: true }
  | { readonly kind: "offline" }
  | { readonly kind: "signed-out"; readonly issuer: RelayTokenIssuer }
  | { readonly kind: "needs-update" }
  | { readonly kind: "unsaved" }
  | { readonly kind: "too-large" }

/** What a person's request to one agent (a prompt they sent, a Stop they pressed) ran into, shown in that agent's pane until it no longer applies. */
export interface PromptFailure {
  readonly agent: AgentRef
  readonly action: "send" | "stop" | "settings" | "audit"
  readonly cause: PromptFailureCause
  readonly kernelName: string
  /** What the person's Try again does, when the notice can offer it: the same request again. */
  readonly retry?: () => void
}

export interface PromptFailureText { readonly what: string; readonly todo: string }

/** The cause as the kernel's connection shows it now; a connected kernel that failed a request refused it. */
export function promptFailureCause(connectivity: KernelConnectivity | undefined, error: unknown): PromptFailureCause {
  if (isPromptTooLargeError(error)) return { kind: "too-large" }
  if (savingStopped(error)) return { kind: "saving-stopped", ...(savingStoppedForGuest(error) ? { guest: true } : {}) }
  switch (connectivity?.state) {
    case "offline": case "unknown": case "connecting": case "reconnecting": case "unreachable": return { kind: "offline" }
    case "access-expired": return { kind: "signed-out", issuer: connectivity.issuer }
    case "needs-update": return { kind: "needs-update" }
    default: return { kind: "refused", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Whether the failure still holds once the kernel is connected again: a refusal stays until the person acts, a lost connection does not. */
export const promptFailureEndsWithConnection = (failure: PromptFailure) => failure.cause.kind === "offline" || failure.cause.kind === "signed-out"
