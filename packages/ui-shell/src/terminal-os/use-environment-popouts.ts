// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useState } from "react"
import type { EnvironmentOperationHandle, KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { tabsForFrame, type ShellState, type WindowFrame } from "@chariox/terminal-os-model"
import { useEnvironmentDrafts } from "./use-environment-drafts.js"
import { useEnvironmentTabModels, waitForEnvironmentModel, type EnvironmentProjectOperations, type KernelOperations } from "./data/use-environment-models.js"
import type { EditedText } from "./environment-parts.js"
import type { WindowPopoutContent } from "./use-window-popouts.js"

const operationSlots: readonly unknown[] = ["operation", "transfer", "draft"]

type TabContent = {
  readonly tabId: string
  readonly projectId: string
  readonly drafts: readonly (readonly [string, EditedText])[]
  readonly operations: KernelOperations
}

function tabContent(value: unknown): value is TabContent {
  if (!value || typeof value !== "object") return false
  const item = value as TabContent
  return typeof item.tabId === "string" && typeof item.projectId === "string"
    && Array.isArray(item.drafts) && item.drafts.every(entry => Array.isArray(entry) && entry.length === 2 && typeof entry[0] === "string" && entry[1] && typeof entry[1].text === "string" && typeof entry[1].edit === "string")
    && Array.isArray(item.operations) && item.operations.every(entry => Array.isArray(entry) && entry.length === 2 && typeof entry[0] === "string" && Array.isArray(entry[1]) && entry[1].every((handle: EnvironmentOperationHandle) => handle && typeof handle.id === "string" && operationSlots.includes(handle.slot) && (handle.pending === undefined || handle.pending === true)))
}

/** Retained text crosses browser documents; operation content is always read from its kernel. */
export function useEnvironmentPopouts(navigator: Navigator, kernels: readonly OutlineKernel[], state: ShellState | null) {
  const drafts = useEnvironmentDrafts(state)
  const [operations, setOperations] = useState<EnvironmentProjectOperations>(new Map())
  const models = useEnvironmentTabModels(navigator, kernels, state, operations)
  const [revision, setRevision] = useState(0)
  const tabs = (state?.desks ?? []).flatMap(desk => desk.windows.flatMap(frame => tabsForFrame(frame).filter(tab => tab.kind === "environment")))
  const held = tabs.flatMap(tab => [...models(tab.id).values()])
  useEffect(() => {
    const remove = held.map(model => {
      const signature = () => JSON.stringify(model.operationHandles())
      let previous = signature()
      return model.state.subscribe(() => {
        const next = signature()
        if (next !== previous) { previous = next; setRevision(value => value + 1) }
      })
    })
    return () => { for (const unsubscribe of remove) unsubscribe() }
  }, [models])
  const version = useMemo(() => ({ revision, drafts: drafts.version }), [revision, drafts.version])
  return useMemo(() => {
    const reported = (projectId: string): KernelOperations => [...operations.get(projectId)?.values() ?? []].flat()
    /** Keeps what the window on the other side of `frame` holds, so a model created later reserves it too. */
    const remember = (frame: WindowFrame, item: TabContent) => setOperations(current => {
      if (JSON.stringify(current.get(item.projectId)?.get(frame.id)) === JSON.stringify(item.operations)) return current
      return new Map(current).set(item.projectId, new Map(current.get(item.projectId)).set(frame.id, item.operations))
    })
    const contentItems = (frame: WindowFrame, value: unknown): readonly TabContent[] => {
      if (!Array.isArray(value)) return []
      const frameTabs = tabsForFrame(frame)
      return value.filter((item): item is TabContent => tabContent(item) && frameTabs.some(tab => tab.kind === "environment" && tab.id === item.tabId && tab.projectId === item.projectId))
    }
    const content: WindowPopoutContent = {
      version,
      read: frame => tabsForFrame(frame).filter(tab => tab.kind === "environment").map(tab => {
        const tabModels = models(tab.id)
        const reportedForTab = reported(typeof tab.projectId === "string" ? tab.projectId : "")
        const reportedByKernel = new Map<KernelId, EnvironmentOperationHandle[]>()
        for (const [kernelId, handles] of reportedForTab) {
          const bucket = reportedByKernel.get(kernelId)
          if (bucket) bucket.push(...handles)
          else reportedByKernel.set(kernelId, [...handles])
        }
        const kernelIds = new Set<KernelId>([...tabModels.keys(), ...reportedByKernel.keys()])
        return {
          tabId: tab.id, projectId: tab.projectId,
          drafts: drafts.snapshot(tab.id),
          operations: [...kernelIds].map(id => {
            const ids = tabModels.get(id)?.operationHandles() ?? []
            return [id, ids.length ? ids : (reportedByKernel.get(id) ?? [])]
          }),
        }
      }),
      receive: (frame: WindowFrame, value: unknown) => {
        for (const item of contentItems(frame, value)) {
          drafts.restore(item.tabId, item.drafts)
          remember(frame, item)
        }
      },
      // Only the operations count: the other side's report confirms the starts it still owns, and its silence lets them go.
      receiveReport: (frame: WindowFrame, value: unknown) => {
        for (const item of contentItems(frame, value)) {
          remember(frame, item)
          for (const [kernelId, handles] of item.operations) void models(item.tabId).get(kernelId)?.resumeOperations(frame.id, handles)
        }
      },
    }
    const awaitReady = (tabId: string, kernelId: KernelId, maxMs = 300) =>
      waitForEnvironmentModel(models(tabId).get(kernelId), maxMs)
    return { drafts, models, content, awaitReady }
  }, [drafts, models, operations, version])
}
