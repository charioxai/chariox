import {
  type CliOptions,
  type PromptAttachmentPart,
  type PromptSubmittedPayload,
  type QueuedPromptCancelledPayload,
  type QueuedPromptSteeredPayload,
  type RuntimeSession,
} from "./cli-types.js"
import type { LocalIpcClient } from "./ipc.js"
import type { CharioxLogger } from "./logging.js"
import {
  cancelActivePromptRequest,
  cancelQueuedPromptRequest,
  respondToInteractionRequest,
  steerQueuedPromptRequest,
  submitPromptRequest,
  type InteractionPasskeyProof,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"
import { launchProviderRun } from "./provider-api.js"
import { getSessionState } from "./session-api.js"
import { describeCliError } from "./runtime.js"
import { resizeSessionTerminal } from "./session-runtime-api.js"
import { resolveAgentLaunchAccountProfile, resolvePromptRecoveryProviderLaunch } from "@chariox/kernel-client/session-lifecycle-state"
import {
  expectPromptSubmittedPayload,
  promptSubmissionOutcomeName,
  promptSubmissionTargetAgentId,
} from "@chariox/kernel-client/prompt-submission"

export {
  promptSubmissionTranscriptMetadata,
} from "@chariox/kernel-client/prompt-submission"

export type PromptSubmissionResult = {
  payload: Pick<PromptSubmittedPayload, "outcome"> & { session: RuntimeSession }
  targetAgentId: string | null
  outcomeName: string
}

export async function submitPromptWithRecovery(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
  targetAgentId: string | null,
  prompt: string,
  attachments: PromptAttachmentPart[],
  getSession: () => RuntimeSession,
  options: CliOptions,
  logger?: CharioxLogger | null,
): Promise<PromptSubmissionResult> {
  try {
    return await submitPrompt(client, sessionId, attachmentId, targetAgentId, prompt, attachments, getSession)
  } catch (error) {
    if (!isRecoverableProviderError(error)) {
      throw error
    }

    logger?.warn("prompt submission hit recoverable provider error", {
      error: describeCliError(error),
      session_id: sessionId,
    })
    const session = getSession()
    const recoveryLaunch = resolvePromptRecoveryProviderLaunch(session, {
      provider: options.provider ?? "",
      model: options.model,
      effort: options.effort,
    }, targetAgentId)
    if (recoveryLaunch.action === "skip_launch") {
      logger?.warn("skipping provider recovery launch", {
        session_id: sessionId,
        reason: recoveryLaunch.reason,
        target_agent_id: targetAgentId,
      })
      throw error
    }
    await launchProviderRun(
      client,
      sessionId,
      recoveryLaunch.launch.provider,
      resolveAgentLaunchAccountProfile(recoveryLaunch.targetAgent, options.accountProfile),
      recoveryLaunch.launch.model,
      recoveryLaunch.launch.effort,
      recoveryLaunch.targetAgentId,
    )
    await resizeSessionTerminal(client, sessionId)
    logger?.info("relaunched provider after recoverable prompt failure", {
      session_id: sessionId,
    })
    return submitPrompt(client, sessionId, attachmentId, targetAgentId, prompt, attachments, getSession)
  }
}

async function submitPrompt(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
  targetAgentId: string | null,
  prompt: string,
  attachments: PromptAttachmentPart[],
  getSession: () => RuntimeSession,
): Promise<PromptSubmissionResult> {
  const response = await client.send<Record<string, unknown>>(
    submitPromptRequest(sessionId, attachmentId, targetAgentId, prompt, attachments),
  )
  const payload = expectPromptSubmittedPayload(response)
  if (payload.session_id !== sessionId) throw new Error("The kernel did not confirm this prompt for its Room.")
  const session = await getSessionState(client, sessionId).catch(() => getSession())
  return {
    payload: { outcome: payload.outcome, session },
    targetAgentId: promptSubmissionTargetAgentId(payload),
    outcomeName: promptSubmissionOutcomeName(payload),
  }
}

export async function cancelActivePrompt(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
  targetAgentId?: string | null,
): Promise<void> {
  await client.send<Record<string, unknown>>(cancelActivePromptRequest(sessionId, attachmentId, targetAgentId))
}

export async function steerQueuedPrompt(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
  targetAgentId: string,
  promptId: string,
): Promise<QueuedPromptSteeredPayload> {
  const response = await client.send<Record<string, unknown>>(
    steerQueuedPromptRequest(sessionId, attachmentId, targetAgentId, promptId),
  )
  const receipt = expectVariant<Record<string, unknown>>(response, "QueuedPromptSteered")
  const promptRecord = Object.hasOwn(receipt, "prompt") && receipt.prompt && typeof receipt.prompt === "object" && !Array.isArray(receipt.prompt)
    ? (receipt.prompt as Record<string, unknown>)
    : undefined
  if (receipt.session_id !== sessionId || !promptRecord || promptRecord.id !== promptId) {
    throw new Error("The kernel did not confirm this queued prompt for its Room.")
  }
  return receipt as unknown as QueuedPromptSteeredPayload
}

export async function cancelQueuedPrompt(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
  targetAgentId: string,
  promptId: string,
): Promise<QueuedPromptCancelledPayload> {
  const response = await client.send<Record<string, unknown>>(
    cancelQueuedPromptRequest(sessionId, attachmentId, targetAgentId, promptId),
  )
  const receipt = expectVariant<Record<string, unknown>>(response, "QueuedPromptCancelled")
  const promptRecord = Object.hasOwn(receipt, "prompt") && receipt.prompt && typeof receipt.prompt === "object" && !Array.isArray(receipt.prompt)
    ? (receipt.prompt as Record<string, unknown>)
    : undefined
  if (receipt.session_id !== sessionId || !promptRecord || promptRecord.id !== promptId) {
    throw new Error("The kernel did not confirm this queued prompt for its Room.")
  }
  return receipt as unknown as QueuedPromptCancelledPayload
}

export async function respondToInteraction(
  client: LocalIpcClient,
  sessionId: string,
  interactionId: string,
  choiceId: string,
  customReply: string | null,
  proof?: InteractionPasskeyProof | null,
): Promise<RuntimeSession> {
  if (!sessionId.trim() || !interactionId.trim() || !choiceId.trim()) {
    throw new Error("interaction response requires non-empty session, interaction, and choice IDs")
  }
  const response = await client.send<Record<string, unknown>>(
    respondToInteractionRequest(sessionId, interactionId, choiceId, customReply, proof),
  )
  const payload = expectVariant<Record<string, unknown>>(response, "InteractionResponded")
  if (
    !Object.hasOwn(payload, "interaction_id") || payload.interaction_id !== interactionId
    || !Object.hasOwn(payload, "choice_id") || payload.choice_id !== choiceId
  ) {
    throw new Error("interaction response identity mismatch")
  }
  // The kernel's reply is an acknowledgement; the terminal reads the Room it repaints from the kernel.
  return getSessionState(client, sessionId)
}

function isRecoverableProviderError(error: unknown): boolean {
  const message = describeCliError(error)
  return message.includes("has no active provider run") || message.includes("cannot perform `submit prompt` while ended")
}

/** MP-08 / MP-10 / MP-11 A07: the owner's protected hand-off answer; the
 * kernel returns only the safe outcome. Never resent on reconnect. */
export async function respondToHandoff(
  client: LocalIpcClient,
  sessionId: string,
  interactionId: string,
  action: import("@chariox/kernel-client/owner-handoff").HandoffResponseAction,
): Promise<import("@chariox/kernel-client/owner-handoff").HandoffOutcome> {
  if (!sessionId.trim() || !interactionId.trim()) {
    throw new Error("hand-off response requires non-empty session and interaction IDs")
  }
  const { respondToHandoffRequest } = await import("@chariox/kernel-client/owner-handoff")
  const response = await client.send<Record<string, unknown>>(respondToHandoffRequest(sessionId, interactionId, action))
  const payload = expectVariant<Record<string, unknown>>(response, "HandoffResolved")
  const outcome = Object.hasOwn(payload, "outcome") && payload.outcome && typeof payload.outcome === "object" && !Array.isArray(payload.outcome)
    ? (payload.outcome as Record<string, unknown>)
    : undefined
  if (!outcome || !Object.hasOwn(outcome, "handoff_id") || outcome.handoff_id !== interactionId) {
    throw new Error("hand-off response identity mismatch")
  }
  return outcome as unknown as import("@chariox/kernel-client/owner-handoff").HandoffOutcome
}

/** MP-08 / MP-10 / MP-11: kernel-wide access or Vault value popup; no session projection. */
export async function respondToKernelAccessDecision(
  client: LocalIpcClient, interactionId: string, choiceId: string,
  proof?: InteractionPasskeyProof | null, customReply: string | null = null,
): Promise<void> {
  if (!interactionId.trim() || !choiceId.trim()) {
    throw new Error("access response requires non-empty interaction and choice IDs")
  }
  const response = await client.send<Record<string, unknown>>(
    respondToInteractionRequest("kernel-access", interactionId, choiceId, customReply, proof),
  )
  const payload = expectVariant<Record<string, unknown>>(response, "KernelAccessDecisionResponded")
  if (!Object.hasOwn(payload, "interaction_id") || payload.interaction_id !== interactionId) {
    throw new Error("access response identity mismatch")
  }
}
