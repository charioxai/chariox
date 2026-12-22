import type {
  PromptAttachmentPart,
  RuntimeAttachment,
  RuntimeSession,
} from "./cli-types.js"
import type { FooterFlash } from "./footer-flash-controller.js"
import type { PendingPromptAttachment } from "./prompt-attachment-state.js"
import {
  promptSubmissionTranscriptMetadata,
  type PromptSubmissionResult,
} from "./prompt-runtime-api.js"
import {
  formatPromptSubmissionBody,
  promptSubmissionFailureTransition,
  promptSubmissionSuccessTransition,
  promptSubmissionAttachmentsToParts,
  parsePromptAgentAliasRoute,
  resolvePromptSubmissionTargetAgentId,
} from "@chariox/kernel-client/prompt-submission"
import type { TranscriptPromptMetadata } from "@chariox/kernel-client/transcript-entry-state"
import type { SubmittedPromptUiSnapshot } from "./prompt-submission-ui-controller.js"
import { NO_FOCUS_AGENT_MESSAGE } from "./cli-runtime-tuning.js"
import { describeCliError } from "./runtime.js"

export type NormalPromptSubmitControllerDeps = {
  promptBlockReason?: (agentId: string | null, alias: string | null) => string | null
  onPromptRejected?: (target: {sessionId: string; agentId: string}) => void
  getPendingAttachments: () => readonly PendingPromptAttachment[]
  waitForPendingAgentFocusTransition: () => Promise<void>
  getFocusedAgentId: () => string | null
  getSession: () => RuntimeSession
  hasAgent: (agentId: string) => boolean
  clearActiveToolLabels: () => void
  setProviderActivityLabel: (label: string | null) => void
  setActiveStatusLabel: (label: string | null) => void
  getAttachment: () => RuntimeAttachment | null
  getSessionId: () => string
  clearPromptText: () => void
  shouldInlineLocalFiles: () => boolean
  preparePromptAttachmentsForSubmit: (
    attachments: PromptAttachmentPart[],
    options: { inlineLocalFiles: boolean },
  ) => Promise<PromptAttachmentPart[]>
  beginSubmittedPromptUi: (rawPrompt: string) => SubmittedPromptUiSnapshot
  renderPromptTranscript: (prompt: string) => string
  appendUserPrompt: (text: string, agentId?: string | null, metadata?: TranscriptPromptMetadata) => void
  submitPrompt: (
    attachmentId: string,
    targetAgentId: string | null,
    prompt: string,
    attachments: PromptAttachmentPart[],
  ) => Promise<PromptSubmissionResult>
  applySessionState: (session: RuntimeSession) => void
  setStreamingAgentId: (agentId: string | null) => void
  setWorking: (working: boolean) => void
  updateSessionChrome: () => void
  setStatusLine: (line: string) => void
  recordPromptAreaHistoryEntry: (sessionId: string, rawPrompt: string) => void
  restoreFailedPromptUi: (snapshot: SubmittedPromptUiSnapshot | null | undefined) => boolean
  getSubmittingAgentId: () => string | null
  clearAgentBusy: (agentId: string | null | undefined) => void
  setSubmittingAgentId: (agentId: string | null) => void
  setSubmitting: (submitting: boolean) => void
  setFatalError: (message: string) => void
  flashFooter: (message: string, tone: FooterFlash["tone"]) => void
  logInfo?: (message: string, fields: Record<string, unknown>) => void
  logError?: (message: string, fields: Record<string, unknown>) => void
  formatError?: (error: unknown) => string
}

export type NormalPromptSubmitController = {
  continueLatest(): Promise<void>
  submit(rawPrompt: string, targetAgentIdOverride?: string | null): Promise<void>
}

export function createNormalPromptSubmitController(
  deps: NormalPromptSubmitControllerDeps,
): NormalPromptSubmitController {
  const formatError = deps.formatError ?? describeCliError

  const continuing = new Set<string>()
  const retryableTurnId = (agentId: string | null) => {
    const activityMap = deps.getSession().agent_activity
    const activity = agentId && activityMap && Object.prototype.hasOwnProperty.call(activityMap, agentId)
      ? activityMap[agentId]
      : null
    const turn = activity?.last_completed_turn
    const outcome = turn?.outcome
    return outcome?.retryable && outcome.kind !== "completed" && outcome.kind !== "cancelled"
      && !activity?.busy && activity?.prompt_status === "none" ? turn?.turn_id : null
  }
  const refuseContinue = () => deps.flashFooter("No retryable turn to continue.", "info")
  const controller = {
    async continueLatest() {
      const agentId = deps.getFocusedAgentId()
      const turnId = retryableTurnId(agentId)
      if (!agentId || !turnId || continuing.has(agentId)) {
        refuseContinue()
        return
      }
      continuing.add(agentId)
      try { await controller.submit("Continue", agentId, turnId) }
      finally { continuing.delete(agentId) }
    },
    async submit(rawPrompt: string, targetAgentIdOverride?: string | null, expectedTurnId?: string) {
      const prompt = formatPromptSubmissionBody(rawPrompt)
      const aliasRoute = parsePromptAgentAliasRoute(prompt)
      const renderedPrompt = aliasRoute?.prompt ?? prompt
      const rawAttachments = promptSubmissionAttachmentsToParts(deps.getPendingAttachments())
      let rejectedTarget: {sessionId: string; agentId: string} | undefined
      let submissionUi: SubmittedPromptUiSnapshot | null = null
      const initialSessionId = deps.getSessionId()
      const initialAttachment = deps.getAttachment()
      const isSameSession = () => deps.getSessionId() === initialSessionId
      try {
        if (!initialAttachment) {
          deps.flashFooter("No session attached.", "error")
          deps.clearPromptText()
          return
        }
        // Consume this Enter before focus or attachment preparation can yield.
        submissionUi = deps.beginSubmittedPromptUi(expectedTurnId ? "/continue" : rawPrompt)
        await deps.waitForPendingAgentFocusTransition()
        if (!isSameSession()) {
          return
        }
        const requestedTargetAgentId = targetAgentIdOverride ?? deps.getFocusedAgentId()
        const targetAgentId = resolvePromptSubmissionTargetAgentId({
          requestedTargetAgentId,
          hasAgent: deps.hasAgent,
        })
        deps.logInfo?.("submitting prompt", {
          chars: prompt.length,
          attachments: rawAttachments.length,
        })
        deps.clearActiveToolLabels()
        deps.setProviderActivityLabel(null)
        deps.setActiveStatusLabel(null)
        const attachment = deps.getAttachment()
        if (!attachment) {
          deps.flashFooter("No session attached.", "error")
          deps.restoreFailedPromptUi(submissionUi)
          return
        }
        if (!targetAgentId && !aliasRoute && !requestedTargetAgentId) {
          // The prompt area addresses the focus agent, and there is none:
          // keep the prompt and say how to pick or create one.
          deps.flashFooter(NO_FOCUS_AGENT_MESSAGE, "error")
          deps.restoreFailedPromptUi(submissionUi)
          return
        }
        const addressedAgent = aliasRoute
          ? deps.getSession().agents.find(agent => agent.alias?.toLowerCase() === aliasRoute.alias.toLowerCase())
          : deps.getSession().agents.find(agent => agent.id === targetAgentId)
        if (addressedAgent) rejectedTarget = {sessionId: initialSessionId, agentId: addressedAgent.id}
        const accountBlock = deps.promptBlockReason?.(targetAgentId, aliasRoute?.alias ?? null)
        if (accountBlock) {
          deps.flashFooter(accountBlock, "error")
          deps.restoreFailedPromptUi(submissionUi)
          return
        }
        const attachments = await deps.preparePromptAttachmentsForSubmit(rawAttachments, {
          inlineLocalFiles: deps.shouldInlineLocalFiles(),
        })
        if (!isSameSession()) {
          return
        }
        if (expectedTurnId && retryableTurnId(targetAgentId) !== expectedTurnId) {
          deps.restoreFailedPromptUi(submissionUi)
          refuseContinue()
          return
        }
        const submission = await deps.submitPrompt(attachment.id, targetAgentId, prompt, attachments)
        if (!isSameSession()) {
          return
        }
        const payload = submission.payload
        const submittedTargetAgentId = submission.targetAgentId ?? targetAgentId
        deps.applySessionState(payload.session)
        const outcomeName = submission.outcomeName
        const transition = promptSubmissionSuccessTransition({
          session: payload.session,
          outcomeName,
          submittedTargetAgentId,
        })
        if (transition.shouldAppendUserPrompt) {
          deps.appendUserPrompt(
            deps.renderPromptTranscript(renderedPrompt),
            submittedTargetAgentId,
            promptSubmissionTranscriptMetadata(payload, submittedTargetAgentId),
          )
        }
        deps.setStreamingAgentId(transition.streamingAgentId)
        deps.setWorking(transition.working)
        deps.updateSessionChrome()
        deps.logInfo?.("prompt submitted", {
          outcome: outcomeName,
          active_prompt_id: transition.activePromptId,
          queued_prompts: transition.queuedPromptCount,
        })
        deps.setStatusLine(transition.statusLine)
        deps.updateSessionChrome()
        deps.recordPromptAreaHistoryEntry(initialSessionId, rawPrompt)
      } catch (error) {
        const rawError = error instanceof Error ? error.message : String(error)
        const message = formatError(error)
        deps.logError?.("prompt submission failed", {
          error: rawError,
        })
        if (!isSameSession()) {
          return
        }
        deps.restoreFailedPromptUi(submissionUi)
        const transition = promptSubmissionFailureTransition({
          session: deps.getSession(),
          submittingAgentId: deps.getSubmittingAgentId(),
        })
        deps.clearAgentBusy(transition.clearBusyAgentId)
        deps.setSubmittingAgentId(transition.submittingAgentId)
        deps.setSubmitting(transition.submitting)
        deps.setStreamingAgentId(transition.streamingAgentId)
        deps.setWorking(transition.working)
        deps.setFatalError(message)
        if (rejectedTarget) deps.onPromptRejected?.(rejectedTarget)
        deps.flashFooter(message, "error")
        deps.updateSessionChrome()
      }
    },
  }
  return controller
}
