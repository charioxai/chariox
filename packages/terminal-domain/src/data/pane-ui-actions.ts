// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel RPC helpers for S3b agent-pane and interaction-card UI actions.
// Deep-imported only by the lazy UI-surface chunk so first-load bundle bytes stay unchanged
// and views never call navigator.requestKernel directly.
import { updateAgentConfigRequest } from "@chariox/kernel-transport/agent-configuration"
import { respondToInteractionRequest } from "@chariox/kernel-transport/interaction"
import type { KernelId, Navigator, UsageLimitAction } from "../index.js"
import { requestPublicAddress, requestVisitorAccess, type VisitorPermission } from "../requests/agent-trigger-requests.js"
import { isPaymentCardInteraction } from "../passkeys/passkey-prompts.js"
import { isAppConfirmationInteraction } from "../room/app-confirmation.js"

type ActionOutcome =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly reason: string }

/** A waiting card as `GetSessionState` sends it (`session.active_interactions[]`), read by the wire names the cards are drawn from
 *  (`room/room-state.ts`). */
type WireInteraction = Readonly<Record<string, unknown>>
const wireRecords = (value: unknown): readonly WireInteraction[] => Array.isArray(value) ? value.filter((item): item is WireInteraction => typeof item === "object" && item !== null) : []
const wireRecord = (value: unknown): WireInteraction | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as WireInteraction : null
const wireText = (value: unknown): string => typeof value === "string" ? value : ""

/** Why a card is the person's alone, or null when an agent may answer `choiceId` on it: a Vault unlock, a secret the person types,
 *  a file the person picks, a payment, an App's confirmation, a sudo or access grant, or a choice that asks for a passkey. */
function personOnlyReason(interaction: WireInteraction, choiceId: string): string | null {
  const id = wireText(interaction.id), operation = wireText(interaction.kernel_operation_id)
  const choices = wireRecords(interaction.choices)
  if (choices.some(choice => choice.vault_unlock !== undefined && choice.vault_unlock !== null)) return "Unlocking the Vault requires the person."
  if (wireRecord(interaction.custom_choice)?.input_kind === "secret") return "A secret the person types requires the person."
  if (/^file_pick:/.test(operation)) return "Choosing files requires the person."
  if (isPaymentCardInteraction(id) || interaction.payment !== undefined && interaction.payment !== null) return "Approving a payment requires the person."
  if (isAppConfirmationInteraction(id) || interaction.app_confirmation !== undefined && interaction.app_confirmation !== null) return "Confirming an App's request requires the person."
  if (/^(?:sudo|access-grant|access-extension):/.test(operation)) return "Kernel access and sudo requests require the person's passkey."
  if (choices.some(choice => choice.id === choiceId && choice.requires_passkey === true)) return "This choice requires the person's passkey."
  return null
}

/** Answers a waiting interaction card in a Room; refuses the cards only the person answers (`personOnlyReason`). */
export async function answerRoomInteraction(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  interactionId: string,
  choiceId: string,
  reply?: string,
): Promise<ActionOutcome> {
  try {
    const state = await navigator.requestKernel(kernelId, { GetSessionState: { session_id: sessionId } })
    const session = wireRecord(wireRecord(state.SessionState)?.session)
    const interaction = wireRecords(session?.active_interactions).find(item => item.id === interactionId)
    if (!interaction) return { ok: false, code: "interaction_not_found", reason: `No active interaction "${interactionId}" in this Room.` }
    const refused = personOnlyReason(interaction, choiceId)
    if (refused) return { ok: false, code: "person_only", reason: refused }
    const custom = wireRecord(interaction.custom_choice)
    if (!wireRecords(interaction.choices).some(choice => choice.id === choiceId) && custom?.id !== choiceId) {
      return { ok: false, code: "choice_not_found", reason: `No choice "${choiceId}" on interaction "${interactionId}".` }
    }
    const response = await navigator.requestKernel(kernelId, respondToInteractionRequest(sessionId, interactionId, choiceId, reply ?? null))
    if (!("InteractionResponded" in response)) return { ok: false, code: "answer_refused", reason: "The kernel did not confirm the answer." }
    return { ok: true, detail: { interaction: interactionId, choice: choiceId } }
  } catch (error) {
    return { ok: false, code: "answer_refused", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Revokes a sudo window or task kernel access grant. */
export async function revokeRoomSudo(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  entryId: string,
): Promise<ActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, { RevokeKernelAccessGrant: { grant_id: entryId } })
    if (!("KernelAccessRevoked" in reply)) return { ok: false, code: "sudo_revoke_failed", reason: "The kernel did not confirm revoking kernel access." }
    return { ok: true, detail: { revoked: entryId } }
  } catch (error) {
    return { ok: false, code: "sudo_revoke_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Records a usage-limit decision for a stopped agent, as UsageLimitStripe does. */
export async function decideAgentUsageLimit(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  agentId: string,
  usageLimit: UsageLimitAction,
): Promise<ActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, updateAgentConfigRequest({ sessionId, agentId, usageLimit }))
    if (!("AgentConfigUpdated" in reply)) return { ok: false, code: "usage_limit_failed", reason: "The kernel did not confirm the usage-limit decision." }
    return { ok: true, detail: { agent: agentId, action: usageLimit.action } }
  } catch (error) {
    return { ok: false, code: "usage_limit_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Enables, disables or deletes an agent trigger in a Room, as RoomWork does. */
export async function changeAgentTrigger(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  triggerId: string,
  action: "enable" | "disable" | "delete" | "new_key",
): Promise<ActionOutcome> {
  try {
    const request = action === "delete"
      ? { DeleteAgentTrigger: { session_id: sessionId, trigger_id: triggerId } }
      : { UpdateAgentTrigger: { session_id: sessionId, trigger_id: triggerId, ...(action === "new_key" ? { new_key: true } : { enabled: action === "enable" }) } }
    const reply = await navigator.requestKernel(kernelId, request)
    const expected = action === "delete" ? "AgentTriggerDeleted" : "AgentTriggerUpdated"
    if (!(expected in reply)) return { ok: false, code: "trigger_change_failed", reason: "The kernel did not confirm the trigger change." }
    return { ok: true, detail: { trigger_id: triggerId, action } }
  } catch (error) {
    return { ok: false, code: "trigger_change_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Lets the agents of an address's visitors use one more thing, or no longer, as the address's Visitors menu does. */
export async function changeVisitorAccess(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  triggerId: string,
  permission: VisitorPermission,
  allowed: boolean,
): Promise<ActionOutcome> {
  try {
    await requestVisitorAccess(navigator, kernelId, sessionId, triggerId, permission, allowed)
    return { ok: true, detail: { trigger_id: triggerId, permission, allowed } }
  } catch (error) {
    return { ok: false, code: "trigger_change_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Opens or closes an HTTP trigger's public address for everybody, as the address's Visitors menu does. */
export async function changePublicAddress(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  triggerId: string,
  open: boolean,
): Promise<ActionOutcome> {
  try {
    const address = await requestPublicAddress(navigator, kernelId, sessionId, triggerId, open)
    return { ok: true, detail: { trigger_id: triggerId, open_to_everybody: open, ...(open && address.url ? { public_url: address.url } : {}) } }
  } catch (error) {
    return { ok: false, code: "trigger_change_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Stops a queued or running Room process, as RoomWork does. */
export async function stopRoomProcess(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  processId: string,
): Promise<ActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, { StopSessionProcesses: { session_id: sessionId, target: { kind: "process", process_id: processId } } })
    if (!("SessionProcessesStopped" in reply)) return { ok: false, code: "process_stop_failed", reason: "The kernel did not confirm stopping the process." }
    return { ok: true, detail: { process_id: processId, stopped: true } }
  } catch (error) {
    return { ok: false, code: "process_stop_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}
