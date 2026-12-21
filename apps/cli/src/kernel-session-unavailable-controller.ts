type KernelSessionUnavailableControllerOptions<TSession extends { id: string }, TAttachment, TProviderRun> = {
  isAttached: () => boolean
  getSession: () => TSession
  getProviderRun: () => TProviderRun | null
  getSessionState: (sessionId: string) => Promise<TSession>
  attachToSession: (sessionId: string) => Promise<TAttachment>
  applyAttachment: (attachment: TAttachment) => void
  projectSession: (session: TSession, providerRun: TProviderRun | null) => TSession
  applySession: (session: TSession) => void
  resetKernelEventSubscription: () => void
  syncKernelEventSubscription: () => Promise<void>
  refreshAgentPanes: (session: TSession) => Promise<void>
  clearLocalBusyStateForAuthoritativeIdle: (session: TSession) => void
  recordDaemonActivity: (activityType: string) => void
  onRecovered: () => void
  onStateLookupFailed: (sessionId: string, message: string, error: unknown) => void
  isSessionUnavailableError: (error: unknown) => boolean
  onTransientFailure: () => void
  transitionToNoSession: (message: string) => Promise<void>
}

export function createKernelSessionUnavailableController<TSession extends { id: string }, TAttachment, TProviderRun>(
  options: KernelSessionUnavailableControllerOptions<TSession, TAttachment, TProviderRun>,
) {
  let inFlight: Promise<void> | null = null
  let inFlightSessionId: string | null = null
  const recover = async (message: string, sessionId: string) => {
    const stillSameSession = () => options.isAttached() && options.getSession().id === sessionId
    if (options.isAttached() && sessionId) {
      try {
        const nextSession = await options.getSessionState(sessionId)
        if (!stillSameSession()) return
        const nextAttachment = await options.attachToSession(sessionId)
        if (!stillSameSession()) {
          return
        }
        options.applyAttachment(nextAttachment)
        options.applySession(options.projectSession(nextSession, options.getProviderRun()))
        options.resetKernelEventSubscription()
        await options.syncKernelEventSubscription()
        if (!stillSameSession()) return
        const recoveredSession = options.getSession()
        await options.refreshAgentPanes(recoveredSession)
        if (!stillSameSession()) return
        options.clearLocalBusyStateForAuthoritativeIdle(recoveredSession)
        options.recordDaemonActivity("kernel_session_unavailable_recovered")
        options.onRecovered()
        return
      } catch (error) {
        if (!stillSameSession()) return
        options.onStateLookupFailed(sessionId, message, error)
        if (!options.isSessionUnavailableError(error)) {
          options.onTransientFailure()
          return
        }
      }
    }
    await options.transitionToNoSession(message)
  }

  const handle = (message: string): Promise<void> => {
    const sessionId = options.getSession().id
    if (inFlight && inFlightSessionId === sessionId) return inFlight
    const recovery = recover(message, sessionId).finally(() => {
      if (inFlight === recovery) {
        inFlight = null
        inFlightSessionId = null
      }
    })
    inFlight = recovery
    inFlightSessionId = sessionId
    return recovery
  }

  return { handle }
}
