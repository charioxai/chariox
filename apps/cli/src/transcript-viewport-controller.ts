export type TranscriptViewportScrollbox = {
  scrollHeight: number
  height: number
  scrollLeft: number
  scrollTop: number
  scrollTo(position: { x: number; y: number }): void
  requestRender(): void
}

export type TranscriptViewportControllerDeps = {
  getScrollbox: () => TranscriptViewportScrollbox | null | undefined
  cancelHistoryScrollRestore: () => void
  setLastTranscriptScrollTop: (scrollTop: number) => void
}

export function createTranscriptViewportController(
  deps: TranscriptViewportControllerDeps,
) {
  const scrollToBottom = () => {
    const scrollbox = deps.getScrollbox()
    if (!scrollbox) {
      return false
    }
    deps.cancelHistoryScrollRestore()
    const scrollHeight = typeof scrollbox.scrollHeight === "number" && Number.isFinite(scrollbox.scrollHeight)
      ? scrollbox.scrollHeight
      : 0
    const height = typeof scrollbox.height === "number" && Number.isFinite(scrollbox.height)
      ? scrollbox.height
      : 0
    const scrollLeft = typeof scrollbox.scrollLeft === "number" && Number.isFinite(scrollbox.scrollLeft)
      ? scrollbox.scrollLeft
      : 0
    const maxScrollTop = Math.max(0, scrollHeight - height)
    scrollbox.scrollTo({ x: scrollLeft, y: maxScrollTop })
    scrollbox.requestRender()
    const nextScrollTop = typeof scrollbox.scrollTop === "number" && Number.isFinite(scrollbox.scrollTop)
      ? scrollbox.scrollTop
      : maxScrollTop
    deps.setLastTranscriptScrollTop(nextScrollTop)
    return true
  }

  return {
    scrollToBottom,
  }
}
