// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelAccessRequester, type KernelAccessRequester } from "./kernel-access-requester.js"
import { appInstallFromWire, type AppInstallPrompt } from "./app-install-wire.js"
export const multidomainMinimumProtocol = 443
import { kernelAccessRequesterMinimumProtocolVersion, kernelAccessTermMinimumProtocolVersion, kernelAccessMinimumProtocolVersion, kernelScopedAccessMinimumProtocolVersion, kernelSudoMinimumProtocolVersion, supportsKernelAccessProtocol } from "@chariox/kernel-transport/kernel-access-protocol"
/** The wire feed was introduced at mapped KA protocol403; this client needs412.
 * Every passkey prompt is a kernel-owned pending
 * interaction, projected as a popup to every terminal connected as its owner,
 * whether or not it shows the prompt's session. The kernel sends the current
 * set on each subscription in `passkey_prompts_changed`. */
// Phase1 main410 does not carry the KA popup feed despite the historical403
// milestone. Use the enforcement-era minimum for the consolidated KA stack.
export const passkeyPopupsMinimumProtocolVersion = kernelAccessMinimumProtocolVersion

/** Older kernels send no prompts: their critical approvals keep the
 * approval dialog's own passkey form (protocol 392). */
export function kernelSupportsPasskeyPopups(protocolVersion: number | null | undefined): boolean {
  return supportsKernelAccessProtocol(protocolVersion, passkeyPopupsMinimumProtocolVersion)
}

/** Protocol 614: how long an access grant lasts. `until_holder_exits` has no deadline;
 * it ends with the approved harness process, a revoke or a kernel restart. */
export type KernelAccessTerm = { readonly minutes: number } | "until_holder_exits"

/** What the kernel established about one prompt; nothing else is shown. It is
 * answered with `RespondToInteraction`: the approve choice with the passkey,
 * or the refuse choice without it. */
/** MP-08 / MP-11 protocol 538: kernel-established display facts, never authority. */
export type SudoRequestPresentation = {
  readonly requester_name: string
  readonly agent_name: string
  readonly session_name: string
  readonly task_summary: string
  readonly task: string
  readonly grant_id?: string | null
  readonly terminal_id: string
}
/** The longest Vault value a client sends for an outside agent's request: the kernel's `VAULT_SECRET_MAX_CHARS`.
 * A longer value is never cut to fit: the client holds it back and keeps what was typed. */
export const vaultSecretMaxLength = 8192
export const exceedsVaultSecretLimit = (value: string): boolean => value.length > vaultSecretMaxLength && Array.from(value).length > vaultSecretMaxLength

export const passkeyLifecycleMinimumProtocolVersion = 538
export type PasskeyPromptClosure = {
  readonly session_id: string
  readonly interaction_id: string
  readonly kind: PasskeyPrompt["kind"]
  readonly expires_at_ms: number
  readonly reason: "expired" | "answered" | "revoked"
}

export type PasskeyPrompt = {
  readonly sudo_request?: SudoRequestPresentation
  readonly requester?: KernelAccessRequester
  readonly approvalUnavailable?: string
  readonly kind: "critical_approval" | "access_grant" | "access_extension" | "sudo" | "vault_secret" | "app_install"
  /** An App install, update or reinstall: the kernel's review of the App. Never expires (`expiresAtMs` is the largest safe integer). */
  readonly appInstall?: AppInstallPrompt
  readonly protocolVersion?: number
  /** Protocol 614: the term an access popup starts on; absent from older kernels. */
  readonly term?: KernelAccessTerm
  readonly lifetimeMinutes?: number
  readonly maxLifetimeMinutes?: number
  /** Resolved from the kernel session snapshot; not a new wire field. */
  readonly agentLabel?: string | null
  /** `kernel-access` is a decision routing id, never a session or grant scope. */
  readonly kernelScopedAccess?: true
  readonly sessionId: string
  readonly sessionAlias: string | null
  readonly interactionId: string
  readonly title: string
  readonly message: string
  readonly approveChoiceId: string
  readonly refuseChoiceId: string
  readonly requestedAtMs: number
  readonly expiresAtMs: number
}

const text = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0

function accessTerm(value: unknown): KernelAccessTerm | undefined {
  if (value === "until_holder_exits") return value
  const minutes = (value as { minutes?: unknown } | null)?.minutes
  return typeof minutes === "number" && Number.isInteger(minutes) && minutes > 0 ? { minutes } : undefined
}

/** A card payment decision: approved only with the typed passkey, never a remembered one (the kernel's rule too). */
export { isPaymentCardInteraction } from "../vault/payment-approval.js"

/** The well-formed prompts of a `passkey_prompts_changed` event. */
export function passkeyPromptsFromEvent(prompts: unknown, protocolVersion: number | null | undefined = passkeyPopupsMinimumProtocolVersion, userAppViews = false): PasskeyPrompt[] {
  if (!kernelSupportsPasskeyPopups(protocolVersion) || !Array.isArray(prompts)) return []
  return prompts.flatMap((item): PasskeyPrompt[] => {
    const value = item as Record<string, unknown> | null
    if (!value) return []
    const detachedAllowed = value.session_id === "" && (
      value.kind === "app_install"
      || (userAppViews && (protocolVersion ?? 0) >= multidomainMinimumProtocol && value.kind === "critical_approval")
    )
    if (!["critical_approval", "access_grant", "access_extension", "sudo", "vault_secret", "app_install"].includes(value.kind as string) || !(text(value.session_id) || detachedAllowed) || !text(value.interaction_id)
      || typeof value.title !== "string" || typeof value.message !== "string"
      || !text(value.approve_choice_id) || !text(value.refuse_choice_id)
      || value.approve_choice_id === value.refuse_choice_id
      || typeof value.requested_at_ms !== "number" || !Number.isFinite(value.requested_at_ms) || value.requested_at_ms < 0
      || typeof value.expires_at_ms !== "number" || !Number.isFinite(value.expires_at_ms) || value.expires_at_ms <= value.requested_at_ms) return []
    const appInstall = value.kind === "app_install" ? appInstallFromWire(value.app_install) : undefined
    if (value.kind === "app_install" && !appInstall) return []
    if (value.kind === "sudo" && !supportsKernelAccessProtocol(protocolVersion, kernelSudoMinimumProtocolVersion)) return []
    const kernelScopedAccess = (value.kind === "access_grant" || value.kind === "access_extension")
      && value.session_id === "kernel-access" && supportsKernelAccessProtocol(protocolVersion, kernelScopedAccessMinimumProtocolVersion)
    const supportsRequester = supportsKernelAccessProtocol(protocolVersion, kernelAccessRequesterMinimumProtocolVersion)
    const term = supportsKernelAccessProtocol(protocolVersion, kernelAccessTermMinimumProtocolVersion) ? accessTerm(value.term) : undefined
    const requester = supportsRequester ? kernelAccessRequester(value.requester) : undefined
    return [{
      ...(requester ? {requester} : {}),
      ...(kernelScopedAccess && !supportsRequester ? {approvalUnavailable: "This machine is too old to approve external agent access. Update it and reconnect. You can still refuse."}
        : kernelScopedAccess && !requester ? {approvalUnavailable: "The machine did not say which program is asking. You can still refuse."} : {}),
      ...(protocolVersion != null && protocolVersion >= 538 && sudoPresentation(value.sudo_request) ? {sudo_request: sudoPresentation(value.sudo_request)!} : {}),
      kind: value.kind as PasskeyPrompt["kind"],
      ...(appInstall ? { appInstall } : {}),
      protocolVersion: protocolVersion ?? undefined,
      ...(kernelScopedAccess || value.kind === "vault_secret" ? { kernelScopedAccess: true as const } : {}),
      ...(term ? { term } : {}),
      ...(typeof value.lifetime_minutes === "number" && Number.isInteger(value.lifetime_minutes) && value.lifetime_minutes > 0 ? { lifetimeMinutes: value.lifetime_minutes } : {}),
      ...(typeof value.max_lifetime_minutes === "number" && Number.isInteger(value.max_lifetime_minutes) && value.max_lifetime_minutes > 0 ? { maxLifetimeMinutes: value.max_lifetime_minutes } : {}),
      sessionId: value.session_id as string,
      sessionAlias: text(value.session_alias) ? value.session_alias : null,
      interactionId: value.interaction_id,
      title: value.title,
      message: value.message,
      approveChoiceId: value.approve_choice_id,
      refuseChoiceId: value.refuse_choice_id,
      requestedAtMs: value.requested_at_ms,
      expiresAtMs: value.expires_at_ms,
    }]
  })
}

export function sudoPresentation(value: unknown): SudoRequestPresentation | undefined {
  if (!value || typeof value !== "object") return undefined
  const v = value as Record<string, unknown>
  if (!["requester_name", "agent_name", "session_name", "task_summary", "task", "terminal_id"].every(k => typeof v[k] === "string")) return undefined
  if (v.grant_id != null && typeof v.grant_id !== "string") return undefined
  return v as SudoRequestPresentation
}

export interface SudoCardContent {
  /** Authoritative title supplied by the kernel's registered `sudo_task_approval` card. */
  readonly title: string
  /** The request text shown on its own line. */
  readonly request: string
  /** Full request text when longer or multiline compared to `request`. */
  readonly fullTask: string | null
  /** Room label when known. */
  readonly room: string | null
  /** Policy explanation from the kernel's registered `sudo_task_approval` message, shown under Details. */
  readonly policy: string | null
}

/** Extracts structured display fields from a kernel-owned sudo approval card or popup without rewriting registered copy. */
export function sudoCardContent(input: {
  readonly title: string
  readonly message: string
  readonly sudoRequest?: SudoRequestPresentation
  readonly sessionAlias?: string | null
}): SudoCardContent {
  const title = input.title.trim()
  const paragraphs = input.message.split(/\n\n+/).map(part => part.trim()).filter(Boolean)
  const policy = paragraphs.length > 1 || (paragraphs.length === 1 && Boolean(input.sudoRequest?.task_summary.trim()))
    ? (paragraphs[0] ?? null)
    : null
  let fallbackRoom: string | null = null
  let fallbackRequest: string | null = null
  if (!input.sudoRequest && paragraphs.length > 1) {
    for (const line of paragraphs.slice(1).join("\n").split("\n")) {
      const trimmed = line.trim()
      const roomMatch = /^(?:Room|Session):\s*(.+)$/i.exec(trimmed)
      if (roomMatch) { fallbackRoom ??= roomMatch[1]!.trim(); continue }
      const requestMatch = /^(?:Request|Task):\s*(.+)$/i.exec(trimmed)
      if (requestMatch) { fallbackRequest ??= requestMatch[1]!.trim(); continue }
    }
  }
  const request = (input.sudoRequest?.task_summary.trim() || fallbackRequest || (!policy ? input.message.trim() : "")).trim()
  const rawTask = input.sudoRequest?.task.trim() ?? ""
  const fullTask = rawTask && rawTask !== request ? rawTask : null
  const room = input.sudoRequest?.session_name.trim() || input.sessionAlias?.trim() || fallbackRoom || null
  return { title, request, fullTask, room, policy }
}

export function passkeyClosuresFromEvent(value: unknown): PasskeyPromptClosure[] {
  if (!Array.isArray(value)) return []
  return value.filter((item): item is PasskeyPromptClosure => !!item && typeof item === "object"
    && text(item.session_id) && text(item.interaction_id)
    && ["critical_approval", "access_grant", "access_extension", "sudo", "vault_secret", "app_install"].includes(item.kind)
    && typeof item.expires_at_ms === "number" && Number.isFinite(item.expires_at_ms)
    && ["expired", "answered", "revoked"].includes(item.reason))
}
