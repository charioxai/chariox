import { sendWithRecoveredAttachment, type RemoteAttachmentRecovery } from "./remote-attachment-recovery.js"
import { setTimeout as sleep } from "node:timers/promises"

import type { RuntimeProviderRun } from "../cli-types.js"
import { LocalIpcClient } from "../ipc.js"
import { cancelActivePromptRequest, submitPromptRequest } from "../ipc-requests.js"
import { describeCliError } from "../runtime.js"
import { preparePromptAttachmentsForSubmit } from "../prompt-attachment-transfer.js"
import type { CodexJsonRpcMessage } from "./codex-json-rpc.js"
import { extractCodexAttachments, extractCodexNativeSkillNames, extractCodexPrompt, extractCodexSkillNames } from "./codex-prompt.js"
import { SKILLS_V2_RUNTIME_CAPABILITY, skillsV2Request } from "@chariox/kernel-client/ipc-skills-v2-requests"
import { codexSkillSelections, nativeSkillCatalog } from "./skills-v2.js"
import { hasExplicitSkillMarker } from "./skill-marker.js"
import { bindCodexDisplayTurn } from "./codex-conversation-controls.js"

export type CodexNativeBindingState = {
  promise: Promise<RuntimeProviderRun> | null
  run: RuntimeProviderRun | null
  structuredEndpoint?: string | null
  displayTurns?: Map<string, { threadId: string, promptId: string }>
}

export async function handleCodexNativeTurnStart(
  message: CodexJsonRpcMessage,
  options: {
    client: LocalIpcClient
    sessionId: string
    attachmentId: string
    recovery?: RemoteAttachmentRecovery
    agentId: string
    bindState: CodexNativeBindingState
    inlineLocalAttachments: boolean
    onPromptStarted?: (promptId: string) => void
    debug: (label: string, payload: unknown) => void
  },
  sendClient: (message: unknown) => void,
) {
  try {
    const bindPromise = await waitForNativeBinding(options.bindState)
    if (!bindPromise) {
      throw new Error("Codex thread is not bound to Chariox yet")
    }
    await bindPromise
    const prompt = extractCodexPrompt(message.params)
    const attachments = await preparePromptAttachmentsForSubmit(extractCodexAttachments(message.params), {
      inlineLocalFiles: options.inlineLocalAttachments,
    })
    const names = extractCodexSkillNames(message.params)
    type Outcome = { Started?: { prompt: { id: string } }, Queued?: { prompt: { id: string } } }
    let outcome: Outcome | undefined
    // MP-08 / MP-10 / MP-11: wire allocation also covers foundation builds.
    // Preserve native admission until the attached kernel advertises v2 runtime.
    // Probe before admission; a catalog/submit failure never retries a prompt.
    let skillsV2 = false
    if (names.length || hasExplicitSkillMarker(prompt)) {
      const status = await options.client.send<{ RelayStatus: { status: { capabilities?: string[] } } }>({ RelayStatus: null })
      skillsV2 = status.RelayStatus.status.capabilities?.includes(SKILLS_V2_RUNTIME_CAPABILITY) === true
    }
    if (skillsV2) {
      const catalog = await nativeSkillCatalog(options.client, options.sessionId, options.agentId)
      const selections = codexSkillSelections(names, catalog, extractCodexNativeSkillNames(message.params))
      const response = await sendWithRecoveredAttachment(() => options.client.send<{ SkillsV2: { result: { kind: string, outcome: Outcome } } }>(
        skillsV2Request({ action: "submit", session_id: options.sessionId, attachment_id: options.attachmentId,
          target_agent_id: options.agentId, prompt, attachments, selections }),
      ), options.recovery)
      outcome = response.SkillsV2?.result.kind === "submitted" ? response.SkillsV2.result.outcome : undefined
    } else {
      const response = await sendWithRecoveredAttachment(() => options.client.send<{ PromptSubmitted: { outcome: Outcome } }>(
        submitPromptRequest(options.sessionId, options.attachmentId, options.agentId, prompt, attachments),
      ), options.recovery)
      outcome = response.PromptSubmitted?.outcome
    }
    const promptId = (outcome?.Started ?? outcome?.Queued)?.prompt.id
    const threadId = message.params?.threadId
    if (!promptId || typeof threadId !== "string") throw new Error("kernel did not return a native prompt identity")
    const turnId = `chariox-native-${promptId}`
    bindCodexDisplayTurn(options.bindState, threadId, turnId, promptId)
    if (outcome?.Started) options.onPromptStarted?.(promptId)
    sendClient({
      id: message.id,
      result: {
        turn: {
          id: turnId,
          items: [],
          itemsView: "notLoaded",
          status: "inProgress",
          error: null,
          startedAt: null,
          completedAt: null,
          durationMs: null,
        },
      },
    })
    options.debug("native_prompt_submitted", { agentId: options.agentId, prompt, attachmentCount: attachments.length })
  } catch (error) {
    options.debug("native_prompt_submit_failed", {
      agentId: options.agentId,
      error: error instanceof Error ? error.message : String(error),
    })
    sendClient({
      id: message.id,
      error: {
        code: -32000,
        message: describeCliError(error),
      },
    })
  }
}

// MP-08 / MP-10: Display thread/turn IDs are projections. Cancellation must
// resolve the display binding, then compare it atomically on the kernel.
export async function handleCodexNativeTurnInterrupt(
  message: CodexJsonRpcMessage,
  options: { client: LocalIpcClient, sessionId: string, attachmentId: string, recovery?: RemoteAttachmentRecovery, agentId: string, bindState: CodexNativeBindingState },
  sendClient: (message: unknown) => void,
) {
  try {
    const turnId = message.params?.turnId
    const bound = typeof turnId === "string" ? options.bindState.displayTurns?.get(turnId) : undefined
    if (!bound || bound.threadId !== message.params?.threadId) {
      throw new Error("Codex display turn is not bound to a Chariox prompt")
    }
    const response = await sendWithRecoveredAttachment(() => options.client.send<Record<string, unknown>>(
      cancelActivePromptRequest(options.sessionId, options.attachmentId, options.agentId, bound.promptId),
    ), options.recovery)
    if (!("PromptCancelled" in response)) throw new Error("kernel did not admit exact-prompt cancellation")
    sendClient({ id: message.id, result: {} })
  } catch (error) {
    sendClient({ id: message.id, error: {
      code: -32000,
      message: describeCliError(error),
    } })
  }
}

async function waitForNativeBinding(bindState: {
  promise: Promise<RuntimeProviderRun> | null
}): Promise<RuntimeProviderRun | null> {
  const deadline = Date.now() + 15_000
  while (Date.now() < deadline) {
    if (bindState.promise) return bindState.promise
    await sleep(100)
  }
  return bindState.promise
}
