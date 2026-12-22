export type RenderTreeNode = {
  id?: string | number | undefined
  requestRender?: (() => void) | undefined
  requestRebuild?: (() => void) | undefined
  getChildren?: (() => RenderTreeNode[]) | undefined
}

type SchedulerTimer = ReturnType<typeof setTimeout>

export function createRenderScheduler(options: {
  schedule?: (callback: () => void) => SchedulerTimer
  clearSchedule?: (timer: SchedulerTimer) => void
  requestRootRender?: () => void
  maxTreesPerFlush?: number
  maxRenderablesPerFlush?: number
}) {
  const schedule = options.schedule ?? ((callback) => setTimeout(callback, 0))
  const clearSchedule = options.clearSchedule ?? clearTimeout
  const normalizeBudget = (value: number | undefined) => (
    typeof value === "number" && Number.isFinite(value)
      ? Math.max(1, Math.floor(value))
      : Number.POSITIVE_INFINITY
  )
  const maxTreesPerFlush = normalizeBudget(options.maxTreesPerFlush)
  const maxRenderablesPerFlush = normalizeBudget(options.maxRenderablesPerFlush)
  const dirtyRenderables = new Set<RenderTreeNode>()
  const dirtyTrees = new Set<RenderTreeNode>()
  let rootDirty = false
  let timer: SchedulerTimer | null = null
  let timerGeneration = 0

  const ensureScheduled = () => {
    if (timer) {
      return
    }
    const generation = ++timerGeneration
    timer = schedule(() => {
      if (generation !== timerGeneration) {
        return
      }
      timer = null
      flush()
    })
  }

  const requestRenderable = (renderable: RenderTreeNode | null | undefined) => {
    if (!renderable) {
      return
    }
    dirtyRenderables.add(renderable)
    ensureScheduled()
  }

  const requestTree = (renderable: RenderTreeNode | null | undefined) => {
    if (!renderable) {
      return
    }
    dirtyTrees.add(renderable)
    ensureScheduled()
  }

  const requestRoot = () => {
    rootDirty = true
    ensureScheduled()
  }

  function flush() {
    timerGeneration += 1
    if (timer) {
      clearSchedule(timer)
      timer = null
    }
    const seen = new Set<string | number>()
    const visited = new Set<RenderTreeNode>()
    let renderedTrees = 0
    for (const tree of [...dirtyTrees]) {
      if (renderedTrees >= maxTreesPerFlush) {
        break
      }
      dirtyTrees.delete(tree)
      requestRenderableTreeRender(tree, seen, visited)
      renderedTrees += 1
    }
    let renderedRenderables = 0
    for (const renderable of [...dirtyRenderables]) {
      if (renderedRenderables >= maxRenderablesPerFlush) {
        break
      }
      const renderableId = renderable.id
      dirtyRenderables.delete(renderable)
      if (renderableId !== undefined && seen.has(renderableId)) {
        continue
      }
      renderable.requestRender?.()
      renderedRenderables += 1
    }
    if (rootDirty) {
      rootDirty = false
      options.requestRootRender?.()
    }
    if (dirtyTrees.size > 0 || dirtyRenderables.size > 0) {
      ensureScheduled()
    }
  }

  return {
    requestRenderable,
    requestTree,
    requestRoot,
    flush,
  }
}

export function requestRenderableTreeRender(
  renderable: RenderTreeNode | null | undefined,
  seen: Set<string | number> = new Set(),
  visited: Set<RenderTreeNode> = new Set(),
) {
  if (!renderable || visited.has(renderable)) {
    return
  }
  visited.add(renderable)
  const renderableId = renderable.id
  if (renderableId !== undefined) {
    if (seen.has(renderableId)) {
      return
    }
    seen.add(renderableId)
  }
  renderable.requestRebuild?.()
  renderable.requestRender?.()
  const children = renderable.getChildren?.()
  if (!Array.isArray(children)) {
    return
  }
  for (const child of children) {
    requestRenderableTreeRender(child, seen, visited)
  }
}
