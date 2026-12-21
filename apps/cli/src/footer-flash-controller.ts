export type FooterFlash = {
  message: string
  tone: "info" | "error"
  display?: "toast"
}

type FooterFlashControllerOptions<TimerHandle> = {
  delayMs: number
  scheduleTimer: (callback: () => void, delayMs: number) => TimerHandle
  clearTimer: (timer: TimerHandle) => void
  setFooterFlash: (flash: FooterFlash | null) => void
  onFooterFlashChange: () => void
}

export type FooterFlashController = {
  flash(message: string, tone: FooterFlash["tone"], display?: "toast"): void
  /** Drops the visible flash when it matches; a later unrelated flash stays. */
  clearIf(matches: (flash: FooterFlash) => boolean): void
  clearTimer(): void
}

export function createFooterFlashController<TimerHandle>(
  options: FooterFlashControllerOptions<TimerHandle>,
): FooterFlashController {
  let pendingTimer: TimerHandle | undefined
  let current: FooterFlash | null = null
  let generation = 0
  const baseDelayMs = typeof options.delayMs === "number" && Number.isFinite(options.delayMs) && options.delayMs >= 0
    ? options.delayMs
    : 0

  const clearPendingTimer = () => {
    if (pendingTimer === undefined) {
      return
    }
    options.clearTimer(pendingTimer)
    pendingTimer = undefined
  }

  return {
    flash(message, tone, display) {
      clearPendingTimer()
      generation += 1
      const flashGeneration = generation
      current = { message, tone, ...(display ? { display } : {}) }
      options.setFooterFlash(current)
      options.onFooterFlashChange()
      pendingTimer = options.scheduleTimer(() => {
        if (generation !== flashGeneration) return
        pendingTimer = undefined
        current = null
        options.setFooterFlash(null)
        options.onFooterFlashChange()
      }, display === "toast" ? 30_000 : baseDelayMs)
    },
    clearIf(matches) {
      if (!current || !matches(current)) return
      generation += 1
      clearPendingTimer()
      current = null
      options.setFooterFlash(null)
      options.onFooterFlashChange()
    },
    clearTimer() {
      generation += 1
      clearPendingTimer()
    },
  }
}
