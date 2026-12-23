import type { TranscriptEntry as KernelTranscriptEntry } from "./kernel-types.js"

type TranscriptPaneKernelFields = Pick<
  KernelTranscriptEntry,
  | "id"
  | "text"
  | "sourceText"
  | "emphasis"
  | "hidden"
  | "historyDeferred"
  | "toggleMode"
  | "blobCollapsible"
  | "blobCollapsed"
  | "blobTitle"
  | "blobSummary"
  | "blobIcon"
> & {
  readonly turnId?: KernelTranscriptEntry["turnId"] | null
}

export type TranscriptPaneEntry = {
  readonly id: TranscriptPaneKernelFields["id"]
  readonly role: string
  readonly text: TranscriptPaneKernelFields["text"]
  readonly sourceText?: TranscriptPaneKernelFields["sourceText"]
  readonly emphasis?: TranscriptPaneKernelFields["emphasis"]
  readonly hidden?: TranscriptPaneKernelFields["hidden"]
  readonly historyDeferred?: TranscriptPaneKernelFields["historyDeferred"]
  readonly turnId?: TranscriptPaneKernelFields["turnId"]
  readonly toggleMode?: TranscriptPaneKernelFields["toggleMode"]
  readonly blobCollapsible?: TranscriptPaneKernelFields["blobCollapsible"]
  readonly blobCollapsed?: TranscriptPaneKernelFields["blobCollapsed"]
  readonly blobTitle?: TranscriptPaneKernelFields["blobTitle"]
  readonly blobSummary?: TranscriptPaneKernelFields["blobSummary"]
  readonly blobIcon?: TranscriptPaneKernelFields["blobIcon"]
}

export type TranscriptPaneRenderable<TEntry extends TranscriptPaneEntry> = {
  entry: TEntry
  wrapper: {
    id: string
    destroyRecursively: () => void
  }
}

export type TranscriptPaneScrollbox = {
  scrollTop: number
  scrollLeft: number
  scrollHeight: number
  height: number
  remove: (id: string) => unknown
  scrollTo: (position: { x: number; y: number }) => unknown
  requestRender: () => unknown
}

const TRANSCRIPT_PANE_BOTTOM_TOLERANCE_PX = 2

export function transcriptEntriesEqual<TEntry extends TranscriptPaneEntry>(
  left: TEntry,
  right: TEntry,
): boolean {
  return left.id === right.id
    && left.role === right.role
    && left.turnId === right.turnId
    && left.text === right.text
    && left.sourceText === right.sourceText
    && left.emphasis === right.emphasis
    && left.hidden === right.hidden
    && left.toggleMode === right.toggleMode
    && left.blobCollapsible === right.blobCollapsible
    && left.blobCollapsed === right.blobCollapsed
    && left.blobTitle === right.blobTitle
    && left.blobSummary === right.blobSummary
    && left.blobIcon === right.blobIcon
}

export function transcriptEntriesShareMountedPrefix<TEntry extends TranscriptPaneEntry>(
  left: TEntry,
  right: TEntry,
): boolean {
  if (left.role !== right.role) {
    return false
  }
  if (left.role === "turn_toggle") {
    return left.turnId === right.turnId
      && left.toggleMode === right.toggleMode
      && left.text === right.text
  }
  return transcriptEntriesEqual(left, right)
}

export function reconcileMountedTranscriptPane<TEntry extends TranscriptPaneEntry>(options: {
  readonly scrollbox: TranscriptPaneScrollbox | undefined
  readonly currentEntries: readonly TEntry[]
  readonly nextEntries: readonly TEntry[]
  readonly renderables: Map<number, TranscriptPaneRenderable<TEntry>>
  readonly clampScrollTop: (scrollTop: number, scrollHeight: number, viewportHeight: number) => number
  readonly rebuild: () => void
  readonly removeEmptyRenderable?: () => void
  readonly mountEntry: (entry: TEntry, requestRender: boolean) => void
  readonly onScrollTop?: (scrollTop: number) => void
}): void {
  const {
    scrollbox,
    currentEntries,
    nextEntries,
    renderables,
    clampScrollTop,
    rebuild,
    removeEmptyRenderable,
    mountEntry,
    onScrollTop,
  } = options

  if (!scrollbox || !Array.isArray(nextEntries) || nextEntries.length === 0) {
    rebuild()
    return
  }

  removeEmptyRenderable?.()

  const previousScrollTop = Number.isFinite(scrollbox.scrollTop) ? scrollbox.scrollTop : 0
  const previousScrollHeight = Number.isFinite(scrollbox.scrollHeight) ? scrollbox.scrollHeight : 0
  const previousViewportHeight = Number.isFinite(scrollbox.height) ? scrollbox.height : 0
  const wasScrolledToBottom = transcriptPaneIsScrolledToBottom(
    previousScrollTop,
    previousScrollHeight,
    previousViewportHeight,
  )
  const safeCurrentEntries = Array.isArray(currentEntries) ? currentEntries : []
  let previousVisibleEntries = safeCurrentEntries.filter(transcriptPaneEntryIsMounted)
  const nextVisibleEntries = nextEntries.filter(transcriptPaneEntryIsMounted)

  const removeEntry = (entry: TEntry) => {
    const renderable = renderables.get(entry.id)
    if (!renderable) {
      return
    }
    scrollbox.remove(renderable.wrapper.id)
    renderable.wrapper.destroyRecursively()
    renderables.delete(entry.id)
  }

  // Retention evicts from the front. Align the surviving rows before diffing
  // their content, including turn toggles that can be reused under a new id.
  const nextIds = new Set(nextVisibleEntries.map((entry) => entry.id))
  const nextFirst = nextVisibleEntries[0]
  let evictedPrefixLength = 0
  while (
    evictedPrefixLength < previousVisibleEntries.length
    && !nextIds.has(previousVisibleEntries[evictedPrefixLength]!.id)
    && (!nextFirst || !transcriptEntriesShareMountedPrefix(previousVisibleEntries[evictedPrefixLength]!, nextFirst))
  ) {
    removeEntry(previousVisibleEntries[evictedPrefixLength]!)
    evictedPrefixLength += 1
  }
  previousVisibleEntries = previousVisibleEntries.slice(evictedPrefixLength)

  let preservedPrefixLength = 0
  while (
    preservedPrefixLength < previousVisibleEntries.length
    && preservedPrefixLength < nextVisibleEntries.length
    && transcriptEntriesShareMountedPrefix(
      previousVisibleEntries[preservedPrefixLength]!,
      nextVisibleEntries[preservedPrefixLength]!,
    )
  ) {
    const previousEntry = previousVisibleEntries[preservedPrefixLength]!
    const nextEntry = nextVisibleEntries[preservedPrefixLength]!
    const renderable = renderables.get(previousEntry.id)
    if (renderable) {
      if (previousEntry.id !== nextEntry.id) {
        renderables.delete(previousEntry.id)
        renderables.set(nextEntry.id, renderable)
      }
      renderable.entry = nextEntry
    }
    preservedPrefixLength += 1
  }

  for (const entry of previousVisibleEntries.slice(preservedPrefixLength)) {
    removeEntry(entry)
  }

  for (const entry of nextVisibleEntries.slice(preservedPrefixLength)) {
    mountEntry(entry, false)
  }

  const currentScrollHeight = Number.isFinite(scrollbox.scrollHeight) ? scrollbox.scrollHeight : 0
  const currentViewportHeight = Number.isFinite(scrollbox.height) ? scrollbox.height : 0
  const currentScrollLeft = Number.isFinite(scrollbox.scrollLeft) ? scrollbox.scrollLeft : 0
  scrollbox.scrollTo({
    x: currentScrollLeft,
    y: wasScrolledToBottom
      ? clampScrollTop(currentScrollHeight - currentViewportHeight, currentScrollHeight, currentViewportHeight)
      : clampScrollTop(previousScrollTop, currentScrollHeight, currentViewportHeight),
  })
  onScrollTop?.(scrollbox.scrollTop)
  scrollbox.requestRender()
}

// Rows a pane mounts: folded-turn rows and deferred history fragments are not.
export function transcriptPaneEntryIsMounted<TEntry extends TranscriptPaneEntry>(
  entry: TEntry,
): boolean {
  return !entry.hidden && !entry.historyDeferred
}

function transcriptPaneIsScrolledToBottom(
  scrollTop: number,
  scrollHeight: number,
  viewportHeight: number,
): boolean {
  if (!Number.isFinite(scrollTop) || !Number.isFinite(scrollHeight) || !Number.isFinite(viewportHeight)) {
    return false
  }
  return scrollTop + viewportHeight >= scrollHeight - TRANSCRIPT_PANE_BOTTOM_TOLERANCE_PX
}
