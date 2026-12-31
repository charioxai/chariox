// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState } from "react"

import { linkFinished, type EnvironmentOperationHandle, type KernelId, type KernelLink, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { environmentKernels, ProjectEnvironmentModel, rememberedEnvironment } from "@chariox/terminal-domain/environment"
import { tabsForFrame, type ShellState } from "@chariox/terminal-os-model"

import { reportUiError } from "../ui-error.js"

type Held = { readonly model: ProjectEnvironmentModel; link: KernelLink; readonly unsubscribe: () => void; active: boolean }
type HeldProject = { readonly navigator: Navigator; readonly kernels: Map<KernelId, Held> }
export type KernelOperations = readonly (readonly [KernelId, readonly EnvironmentOperationHandle[]])[]
/** Per Project, what each window on the other side of a pop-out (keyed by the popped-out frame) last reported. */
export type EnvironmentProjectOperations = ReadonlyMap<string, ReadonlyMap<string, KernelOperations>>
export type Models = ReadonlyMap<KernelId, ProjectEnvironmentModel>
const empty: Models = new Map()
const emptyModels: ReadonlyMap<string, Models> = new Map()
const emptyLookup = (): Models => empty

/** Waits briefly for a Project Environment model's first answer so clicking Environment opens filled instead of empty. */
export function waitForEnvironmentModel(model: ProjectEnvironmentModel | undefined, maxMs = 300): Promise<void> | null {
  if (!model || model.state.get().environment !== null) return null
  return new Promise<void>(resolve => {
    let done = false
    const finish = () => { if (done) return; done = true; clearTimeout(timer); unsubscribe(); resolve() }
    const unsubscribe = model.state.subscribe(() => {
      if (model.state.get().environment !== null) finish()
    })
    if (model.state.get().environment !== null) { finish(); return }
    const timer = setTimeout(finish, maxMs)
  })
}

/** Operations and saved records belong to their Project and kernel; a closed window pauses reads without losing its last record. */
export function useEnvironmentTabModels(navigator: Navigator, kernels: readonly OutlineKernel[], state: ShellState | null, operations?: EnvironmentProjectOperations): (tabId: string) => Models {
  const requests: ModelRequest[] = []
  for (const desk of state?.desks ?? []) {
    for (const frame of desk.windows) {
      for (const tab of tabsForFrame(frame)) {
        if ((tab.kind !== "environment" && tab.kind !== "project") || typeof tab.projectId !== "string") continue
        const projectId = tab.projectId
        requests.push({
          id: tab.id,
          projectId,
          kernelIds: kernels.filter(kernel => kernel.projects.some(project => project.id === projectId)).map(kernel => kernel.id),
          operations: [...operations?.get(projectId) ?? []],
          connected: shownKernels(navigator, kernels, projectId),
        })
      }
    }
  }
  const models = useHeldModels(navigator, requests, () => kernels.flatMap(kernel => kernel.projects.flatMap(project => project.id ? [[project.id, kernel.id] as const] : [])))
  return useMemo(() => models.size === 0 ? emptyLookup : (tabId: string) => models.get(tabId) ?? empty, [models])
}

/** The machines an Environment window shows: the connected ones it can read, and those whose record of the Project is remembered, drawn from that until they answer. */
function shownKernels(navigator: Navigator, kernels: readonly OutlineKernel[], projectId: string): readonly KernelId[] {
  const remembered = kernels.filter(kernel => kernel.projects.some(project => project.id === projectId) && rememberedEnvironment(navigator.data, kernel.id, projectId)?.environment)
  return [...new Set([...environmentKernels(kernels, projectId), ...remembered].map(kernel => kernel.id))]
}

/** Retains a launch popup's models for each of its Projects, including unfinished starts. */
export function useEnvironmentModels(navigator: Navigator, requests: readonly { readonly projectId: string; readonly kernelIds: readonly KernelId[] }[]): ReadonlyMap<string, Models> {
  return useHeldModels(navigator, requests.map(({ projectId, kernelIds }) => ({ id: projectId, projectId, kernelIds, connected: kernelIds })),
    () => requests.flatMap(({ projectId, kernelIds }) => kernelIds.map(id => [projectId, id] as const)))
}

type ModelRequest = { readonly id: string; readonly projectId: string; readonly kernelIds: readonly KernelId[]; readonly connected: readonly KernelId[]; readonly operations?: readonly (readonly [string, KernelOperations])[] }

function useHeldModels(navigator: Navigator, requests: readonly ModelRequest[], readRetained: () => readonly (readonly [string, KernelId])[]): ReadonlyMap<string, Models> {
  const held = useRef(new Map<string, HeldProject>())
  const [activity, setActivity] = useState(0)
  const [generation, changed] = useReducer((count: number) => count + 1, 0)
  const wanted = requests.length === 0 ? "" : JSON.stringify(requests)
  const keep = held.current.size === 0 ? "" : JSON.stringify(readRetained())
  // Before the browser paints, so a remembered Environment is on the window's first frame.
  useLayoutEffect(() => {
    if (held.current.size === 0 && wanted === "") return
    const tabs = wanted === "" ? [] : JSON.parse(wanted) as ModelRequest[]
    const retained = keep === "" ? [] : JSON.parse(keep) as readonly (readonly [string, KernelId])[]
    const wantedKernels = new Map<string, Set<KernelId>>()
    for (const tab of tabs) {
      let set = wantedKernels.get(tab.projectId)
      if (!set) { set = new Set(); wantedKernels.set(tab.projectId, set) }
      for (const id of tab.kernelIds) set.add(id)
    }
    const retainedKeys = new Set<string>()
    for (const [project, kernel] of retained) retainedKeys.add(`${project}\u001f${kernel}`)
    const release = (entry: Held) => { entry.unsubscribe(); entry.model.close(); void entry.link.close() }
    let mutated = false
    for (const [projectId, project] of held.current) {
      const wantedForProject = wantedKernels.get(projectId)
      for (const [id, entry] of project.kernels) {
        if (project.navigator === navigator && (wantedForProject?.has(id) || entry.model.hasUnfinishedOperations())) continue
        if (project.navigator === navigator && retainedKeys.has(`${projectId}\u001f${id}`)) {
          if (entry.active) { entry.model.pause(); void entry.link.close(); entry.active = false; mutated = true }
          continue
        }
        release(entry)
        project.kernels.delete(id)
        mutated = true
      }
      if (project.kernels.size === 0) { held.current.delete(projectId); mutated = true }
    }
    for (const { projectId, connected, operations } of tabs) {
      let project = held.current.get(projectId)
      if (!project) {
        if (connected.length === 0) continue
        project = { navigator, kernels: new Map<KernelId, Held>() }
        held.current.set(projectId, project)
      }
      // A previously admitted machine keeps its model while it reconnects; a link that finished meanwhile is replaced under it.
      for (const id of connected) {
        const existing = project.kernels.get(id)
        if (existing) {
          if (!existing.active) { existing.link = navigator.openViewLink(id); existing.active = true; existing.model.start(); mutated = true }
          if (linkFinished(existing.link.status())) { const old = existing.link; existing.link = navigator.openViewLink(id); void old.close(); mutated = true }
          continue
        }
        // The model sends through the entry, so a replaced link serves the same drafts and operation ids.
        const model = new ProjectEnvironmentModel({ send: (request, options) => entry.link.send(request, options) }, projectId, { newOperationId: () => crypto.randomUUID(), setTimer: (callback, milliseconds) => setTimeout(callback, milliseconds), clearTimer: timer => clearTimeout(timer as ReturnType<typeof setTimeout>), report: reportUiError, remembered: rememberedEnvironment(navigator.data, id, projectId) })
        let active = model.hasUnfinishedOperations()
        const unsubscribe = model.state.subscribe(() => {
          const next = model.hasUnfinishedOperations()
          if (next !== active) { active = next; setActivity(value => value + 1) }
        })
        const entry: Held = { model, link: navigator.openViewLink(id), unsubscribe, active: true }
        project.kernels.set(id, entry)
        model.start()
        mutated = true
      }
      for (const [sender, kernels] of operations ?? []) for (const [kernelId, ids] of kernels) {
        const entry = project.kernels.get(kernelId)
        if (entry) void entry.model.resumeOperations(sender, ids)
      }
    }
    if (mutated) changed()
  }, [navigator, wanted, keep, activity])
  useEffect(() => () => {
    for (const tab of held.current.values()) for (const entry of tab.kernels.values()) { entry.unsubscribe(); entry.model.close(); void entry.link.close() }
    held.current.clear()
  }, [])
  return useMemo(() => {
    if (wanted === "" || held.current.size === 0) return emptyModels
    const tabs = JSON.parse(wanted) as ModelRequest[]
    const result = new Map<string, Models>()
    for (const tab of tabs) {
      const project = held.current.get(tab.projectId)
      if (project?.navigator === navigator) {
        const models = new Map<KernelId, ProjectEnvironmentModel>()
        for (const id of tab.kernelIds) {
          const entry = project.kernels.get(id)
          if (entry) models.set(id, entry.model)
        }
        result.set(tab.id, models)
      } else {
        result.set(tab.id, empty)
      }
    }
    return result
  }, [navigator, wanted, generation])
}
