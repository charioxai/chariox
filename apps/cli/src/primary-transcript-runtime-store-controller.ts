export type PrimaryTranscriptRuntimeEntryRenderable = {
  wrapper: {
    y?: number
  }
}

export type PrimaryTranscriptRuntimeStoreOptions = {
  initialMountedTranscriptAgentId?: string | null
}

export function createPrimaryTranscriptRuntimeStoreController<
  TEntryRenderable extends PrimaryTranscriptRuntimeEntryRenderable,
  TEmptyRenderable,
  TToolUpdate,
>(options: PrimaryTranscriptRuntimeStoreOptions = {}) {
  const tools = new Map<string, TToolUpdate>()
  const activeToolLabels = new Map<string, string>()
  const transcriptRenderables = new Map<number, TEntryRenderable>()
  let emptyTranscriptRenderable: TEmptyRenderable | undefined
  let lastTranscriptScrollTop = 0
  let mountedTranscriptAgentId = options.initialMountedTranscriptAgentId ?? null

  const setEmptyRenderable = (renderable: TEmptyRenderable | undefined) => {
    emptyTranscriptRenderable = renderable
  }

  const setLastScrollTop = (scrollTop: number) => {
    lastTranscriptScrollTop = Number.isFinite(scrollTop) && scrollTop >= 0 ? scrollTop : 0
  }

  const entryWrapperY = (entryId: number) => {
    const y = transcriptRenderables.get(entryId)?.wrapper.y
    return typeof y === "number" && Number.isFinite(y) ? y : null
  }

  const setMountedTranscriptAgentId = (agentId: string | null) => {
    mountedTranscriptAgentId = agentId
  }

  return {
    tools,
    activeToolLabels,
    transcriptRenderables,
    hasMountedSurface: () => transcriptRenderables.size > 0 || emptyTranscriptRenderable !== undefined,
    getEmptyRenderable: () => emptyTranscriptRenderable,
    setEmptyRenderable,
    getLastScrollTop: () => lastTranscriptScrollTop,
    setLastScrollTop,
    getMountedTranscriptAgentId: () => mountedTranscriptAgentId,
    setMountedTranscriptAgentId,
    clearTools: () => {
      tools.clear()
    },
    deleteTool: (mergeKey: string) => {
      tools.delete(mergeKey)
    },
    activeToolLabelValues: () => activeToolLabels.values(),
    clearActiveToolLabels: () => {
      activeToolLabels.clear()
    },
    entryWrapperY,
  }
}
