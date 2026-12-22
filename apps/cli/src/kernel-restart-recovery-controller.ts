type KernelRestartRecoveryControllerOptions<TSession, TAttachment> = {
  initialDelayMs?: number
  maxDelayMs?: number
  isClosing: () => boolean
  isAttached: () => boolean
  isDisconnected: () => boolean
  getSessionId: () => string | null
  getSessionState: (sessionId: string) => Promise<TSession>
  resumeAttachedSession: () => Promise<boolean>
  attachToSession: (sessionId: string) => Promise<TAttachment>
  projectSession: (session: TSession) => TSession
  applyAttachment: (attachment: TAttachment) => void
  applySession: (session: TSession) => void
  resetKernelEventSubscription: () => void
  syncKernelEventSubscription: () => Promise<void>
  refreshAgentPanes: () => Promise<void>
  clearLocalBusyStateForAuthoritativeIdle: () => void
  onRecovered: () => void
  onAttemptFailed: (sessionId: string, error: unknown) => void
  sleep: (delayMs: number) => Promise<void>
}

export type KernelRestartRecoveryController = {
  recover(): Promise<void> | null
  isInFlight(): boolean
}

export function createKernelRestartRecoveryController<TSession, TAttachment>(
  options: KernelRestartRecoveryControllerOptions<TSession, TAttachment>,
): KernelRestartRecoveryController {
  const initialDelayMs = typeof options.initialDelayMs === "number" && Number.isFinite(options.initialDelayMs) && options.initialDelayMs >= 0
    ? options.initialDelayMs
    : 250
  const maxDelayMs = typeof options.maxDelayMs === "number" && Number.isFinite(options.maxDelayMs) && options.maxDelayMs >= initialDelayMs
    ? options.maxDelayMs
    : Math.max(initialDelayMs, 5_000)
  let inFlight: Promise<void> | null = null
  let inFlightSessionId: string | null = null

  const stillRecoveringSession = (sessionId: string) => (
    !options.isClosing()
    && options.isAttached()
    && options.getSessionId() === sessionId
  )

  return {
    recover() {
      const sessionId = options.getSessionId()
      if (inFlight && inFlightSessionId === sessionId) {
        return inFlight
      }

      if (!options.isAttached() || !sessionId || !options.isDisconnected()) {
        return null
      }

      // MP-08/MP-10: healthy control traffic does not repair an event binding.
      // Once admitted, finish this session's repair unless it closes or changes.
      const run = (async () => {
        let delayMs = initialDelayMs
        while (stillRecoveringSession(sessionId)) {
          try {
            const nextSession = await options.getSessionState(sessionId)
            if (!stillRecoveringSession(sessionId)) {
              return
            }
            // Planned reloads transfer this attachment. Replace it only when
            // the kernel rejects the existing subscription, not on carrier loss.
            if (!await options.resumeAttachedSession()) {
              if (!stillRecoveringSession(sessionId)) return
              const nextAttachment = await options.attachToSession(sessionId)
              if (!stillRecoveringSession(sessionId)) return
              options.applyAttachment(nextAttachment)
            }
            if (!stillRecoveringSession(sessionId)) return
            options.applySession(options.projectSession(nextSession))
            options.resetKernelEventSubscription()
            await options.syncKernelEventSubscription()
            if (!stillRecoveringSession(sessionId)) return
            await options.refreshAgentPanes()
            if (!stillRecoveringSession(sessionId)) return
            options.clearLocalBusyStateForAuthoritativeIdle()
            options.onRecovered()
            return
          } catch (error) {
            if (!stillRecoveringSession(sessionId)) return
            options.onAttemptFailed(sessionId, error)
            await options.sleep(delayMs)
            delayMs = Math.min(delayMs * 2, maxDelayMs)
          }
        }
      })().finally(() => {
        if (inFlight === run) {
          inFlight = null
          inFlightSessionId = null
        }
      })
      inFlight = run
      inFlightSessionId = sessionId
      return run
    },
    isInFlight() {
      return inFlight !== null
    },
  }
}
