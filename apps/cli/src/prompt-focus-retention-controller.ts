export type PromptFocusRetentionControllerDeps<TimerHandle> = {
  delayMs: number
  scheduleTimer: (callback: () => void, delayMs: number) => TimerHandle
  isAttached: () => boolean
  focusPromptInput: () => void
}

export type PromptFocusRetentionController = {
  retainFocus(): void
}

export function createPromptFocusRetentionController<TimerHandle>(
  deps: PromptFocusRetentionControllerDeps<TimerHandle>,
): PromptFocusRetentionController {
  const delayMs = typeof deps.delayMs === "number" && Number.isFinite(deps.delayMs) && deps.delayMs >= 0
    ? deps.delayMs
    : 0
  return {
    retainFocus() {
      if (!deps.isAttached()) {
        return
      }
      deps.scheduleTimer(() => {
        if (!deps.isAttached()) {
          return
        }
        deps.focusPromptInput()
      }, delayMs)
    },
  }
}
