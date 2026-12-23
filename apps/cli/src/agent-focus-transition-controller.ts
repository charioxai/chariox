export type AgentFocusTransitionController = {
  hasPending(): boolean
  track<T>(operation: () => Promise<T>): Promise<T>
  wait(): Promise<void>
}

export function createAgentFocusTransitionController(): AgentFocusTransitionController {
  const pendingTransitions = new Set<Promise<void>>()

  return {
    hasPending() {
      return pendingTransitions.size > 0
    },
    async track<T>(operation: () => Promise<T>): Promise<T> {
      const transition = operation()
      const completion = transition.then(
        () => undefined,
        () => undefined,
      )
      pendingTransitions.add(completion)
      try {
        return await transition
      } finally {
        pendingTransitions.delete(completion)
      }
    },
    async wait() {
      while (pendingTransitions.size > 0) {
        await Promise.all([...pendingTransitions])
      }
    },
  }
}
