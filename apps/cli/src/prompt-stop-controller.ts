type PromptStopAttachment = {
  id: string
}

type PromptStopActivePrompt = {
  target_agent_id?: string | null
}

type PromptStopControllerOptions = {
  getAttachment: () => PromptStopAttachment | null | undefined
  getActivePrompt: () => PromptStopActivePrompt | null | undefined
  getSessionId: () => string
  getFallbackStreamingAgentId: () => string | null
  getCancellableTaskAgentId?: () => string | null
  onNothingToCancel?: () => void
  cancelActivePrompt: (sessionId: string, attachmentId: string, targetAgentId?: string | null) => Promise<void>
  onCancellationRequested: (targetAgentId: string | null) => void
  onCancellationFailed: (error: unknown) => void
}

export type PromptStopController = {
  request(): Promise<boolean>
  reset(): void
  isInFlight(): boolean
}

export function createPromptStopController(
  options: PromptStopControllerOptions,
): PromptStopController {
  let inFlight = false
  let generation = 0

  return {
    async request() {
      const attachment = options.getAttachment()
      const prompt = options.getActivePrompt()
      if (inFlight || !attachment) {
        return false
      }

      // MP-08 / MP-09 / MP-10 / MP-11 A10/G03: preserve this target across I/O.
      const sessionId = options.getSessionId()
      const targetAgentId = prompt
        ? prompt.target_agent_id ?? options.getFallbackStreamingAgentId()
        : options.getCancellableTaskAgentId?.() ?? null
      if (!prompt && !targetAgentId) {
        options.onNothingToCancel?.()
        return false
      }
      inFlight = true
      const requestGeneration = ++generation
      const isCurrent = () => requestGeneration === generation
        && options.getSessionId() === sessionId
        && options.getAttachment()?.id === attachment.id
      try {
        await options.cancelActivePrompt(sessionId, attachment.id, targetAgentId)
        if (!isCurrent()) {
          return false
        }
        options.onCancellationRequested(targetAgentId)
        return true
      } catch (error) {
        if (!isCurrent()) {
          return false
        }
        inFlight = false
        options.onCancellationFailed(error)
        return false
      }
    },
    reset() {
      generation += 1
      inFlight = false
    },
    isInFlight() {
      return inFlight
    },
  }
}
