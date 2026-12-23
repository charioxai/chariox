export function createAgentPaneRuntimeStoreController<
  TScrollbox,
  TEntryRenderable,
  TEmptyRenderable,
  TToolUpdate,
>() {
  const currentAuxiliaryAgentIds: Array<string | null> = []
  const scrollboxes = new Map<string, TScrollbox>()
  const entryRenderables = new Map<string, Map<number, TEntryRenderable>>()
  const emptyRenderables = new Map<string, TEmptyRenderable>()
  const toolStates = new Map<string, Map<string, TToolUpdate>>()

  return {
    hasMountedSurface: (agentId: string) => (entryRenderables.get(agentId)?.size ?? 0) > 0 || emptyRenderables.has(agentId),
    scrollboxes,
    entryRenderables,
    emptyRenderables,
    toolStates,
    toolUpdatesForAgent: (agentId: string) => toolStates.get(agentId)?.values(),
    unregisterScrollbox: (agentId: string) => {
      scrollboxes.delete(agentId)
    },
    registerScrollbox: (agentId: string, scrollbox: TScrollbox) => {
      scrollboxes.set(agentId, scrollbox)
    },
    getCurrentAuxiliaryAgentId: (auxiliaryIndex: number) => {
      if (!Number.isSafeInteger(auxiliaryIndex) || auxiliaryIndex < 0) return null
      return currentAuxiliaryAgentIds[auxiliaryIndex] ?? null
    },
    setCurrentAuxiliaryAgentId: (auxiliaryIndex: number, agentId: string | null) => {
      if (!Number.isSafeInteger(auxiliaryIndex) || auxiliaryIndex < 0) return
      currentAuxiliaryAgentIds[auxiliaryIndex] = agentId
    },
    clearCurrentAuxiliaryAgentIds: () => {
      currentAuxiliaryAgentIds.length = 0
    },
  }
}
