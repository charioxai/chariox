// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred `$` skill-picker catalog watcher & matching helpers: loaded only once the person types `$`.
import { reconcileSkillChips, skillFocusOf, skillPickerRows, skillsCatalogResource, type DataStore, type KernelId, type Navigator, type SkillCatalogView } from "@chariox/terminal-domain"
import { readSkillCatalog, skillsRuntimeAvailable, skillsSend } from "@chariox/terminal-domain/skills"
import { reportBackgroundReadError } from "../ui-error.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"
import type { SkillsRuntime } from "./use-skills.js"

export { reconcileSkillChips, skillFocusOf, skillPickerRows }

const catalogPollMs = 30_000

export function watchSkillPickerCatalog(params: {
  readonly navigator: Navigator
  readonly store: DataStore
  readonly kernelId: KernelId
  readonly projectId: string | null
  readonly agentId: string | null
  readonly onCatalog: (catalog: SkillCatalogView | null) => void
  readonly onRuntime: (runtime: SkillsRuntime) => void
}): () => void {
  const { navigator, store, kernelId, projectId, agentId, onCatalog, onRuntime } = params
  const resourceParams = { projectId, agentId }
  let live = true
  let runtimeReady = false

  const emitHeld = () => {
    if (!live) return
    const view = store.view(skillsCatalogResource, kernelId, resourceParams)
    onCatalog(view.state === "data" ? view.data : null)
  }
  emitHeld()
  const stopStore = store.subscribe(emitHeld)

  const kernelLinkReady = () => {
    if (!navigator.kernels) return true
    return navigator.kernels.get().byId[kernelId]?.link?.state === "ready"
  }

  let stopPoll: (() => void) | null = null
  let stopEvents: (() => void) | null = null

  const stopNetwork = () => {
    stopPoll?.()
    stopPoll = null
    stopEvents?.()
    stopEvents = null
  }

  const startNetwork = () => {
    if (!live || stopPoll || !kernelLinkReady()) return
    const send = skillsSend(navigator, kernelId)
    const load = async () => {
      let catalog: SkillCatalogView
      if (runtimeReady) {
        catalog = await readSkillCatalog(send, projectId, agentId)
      } else {
        const [available, outcome] = await Promise.all([
          skillsRuntimeAvailable(navigator, kernelId),
          readSkillCatalog(send, projectId, agentId).then(
            value => ({ ok: true as const, value }),
            error => ({ ok: false as const, error }),
          ),
        ])
        if (!available) { if (live) onRuntime("missing"); return pollDone }
        runtimeReady = true
        if (!outcome.ok) throw outcome.error
        catalog = outcome.value
      }
      if (!live) return
      const held = store.view(skillsCatalogResource, kernelId, resourceParams)
      onRuntime("ready")
      if (held.state === "data" && held.data.revision > catalog.revision) return
      store.put(skillsCatalogResource, kernelId, resourceParams, catalog)
    }
    stopPoll = pollWhileVisible(() => load().catch(error => { reportBackgroundReadError("skills.catalog", error); throw error }), { intervalMs: catalogPollMs })
    stopEvents = navigator.onSkillsChanged((changed, change) => {
      if (changed === kernelId && change.kind === "changed") void load().catch(error => reportBackgroundReadError("skills.catalog", error))
    })
  }

  const stopKernels = navigator.kernels?.subscribe(() => {
    if (kernelLinkReady()) startNetwork()
    else stopNetwork()
  })
  startNetwork()

  return () => {
    live = false
    stopNetwork()
    stopKernels?.()
    stopStore()
  }
}
