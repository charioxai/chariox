// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Files window: the owner's files on the machine this window belongs to.
// Under Option B (row 1026), each Files window belongs to its machine, shows no in-window machine label/picker,
// and is put away (mounted-hidden) when the top-bar chip switches to another machine.
import { memo, useCallback, useEffect, useMemo, useReducer } from "react"
import type { FilesRegistryApi, KernelId, OutlineKernel } from "@chariox/terminal-domain"
import type { FilesLocation } from "@chariox/terminal-os-model"

import { cachedViewMarks } from "../../../platform/os-view-cache-window.js"
import { LoadingMark } from "../../loading-mark.js"
import type { DetectFormat } from "./files-format.js"
import type { FilesBrowserProps } from "./files-browser.js"
import { FilesBrowserView } from "./files-browser-view.js"
import { useDeviceTransfers } from "./files-device-transfers.js"
import { filesReducer, restoreFilesState } from "./files-state.js"

interface FilesWindowProps {
  readonly files: FilesRegistryApi
  /** The machine this Files window belongs to (preferred over `initial`). */
  readonly kernel?: OutlineKernel | null
  readonly initial?: KernelId | null
  readonly kernels: readonly OutlineKernel[]
  readonly directoryReady?: boolean
  readonly detect?: DetectFormat
  readonly split?: FilesBrowserProps["split"]
  readonly place?: { readonly saved: FilesLocation | null; readonly save: (place: FilesLocation) => void }
}

export const FilesWindow = memo(function FilesWindow({ files, kernel, initial = null, kernels, directoryReady = true, detect, split, place }: FilesWindowProps) {
  const [state, dispatch] = useReducer(filesReducer, place?.saved ?? null, restoreFilesState)
  const device = useDeviceTransfers()
  const targetId = kernel?.id ?? initial ?? place?.saved?.kernel ?? null
  const first = kernels.find(entry => entry.availability.listed)
  const shown = kernel ?? kernels.find(entry => entry.id === targetId) ?? (targetId === null && directoryReady ? first : undefined)
  const machine = shown && state.machines[shown.id]
  useEffect(() => {
    if (!place || !shown || !machine) return
    const { folder, treeRoot, expanded, active, tabs } = machine
    const next = { kernel: shown.id, folder, view: state.view, mode: state.mode, treeRoot, expanded, active, tabs }
    if (JSON.stringify(next) !== JSON.stringify(place.saved)) place.save(next)
  }, [place, shown, machine, state.view, state.mode])
  const shownId = shown?.id ?? null
  const peers = useMemo(
    () => shownId ? kernels.filter(entry => entry.id !== shownId && !entry.shared && entry.availability.listed && entry.name.trim().length > 0) : [],
    [kernels, shownId],
  )
  const peerMachines = useMemo(() => peers.map(entry => entry.name), [peers])
  const resolvePeer = useCallback((name: string) => peers.find(entry => entry.name === name)?.id ?? name, [peers])
  const names = useCallback((id: KernelId) => kernels.find(entry => entry.id === id)?.name ?? "", [kernels])
  if (!shown) return directoryReady
    ? <div className="placeholder-view" {...cachedViewMarks("files", true)}><strong>{targetId !== null && first ? "This machine was removed" : "No machines online"}</strong></div>
    : <LoadingMark {...cachedViewMarks("files", false)} />
  return <FilesBrowserView registry={files} kernel={shown} picker={null} names={names} peerMachines={peerMachines} resolvePeer={resolvePeer} state={state} dispatch={dispatch} device={device} start={null} request={null} {...(split ? { split } : {})} ownWindow {...(detect ? { detect } : {})} />
})
