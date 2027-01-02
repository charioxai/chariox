// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../../design-system/ActionButton.js"
import { FileInput } from "../../../design-system/FileInput.js"
import { NavRowButton } from "../../../design-system/NavRowButton.js"
import { OpenArea } from "../../../design-system/OpenArea.js"
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { Overlay } from "../../overlay.js"
import { useCompact } from "../../use-compact.js"
import { PhoneFiles } from "./phone-files.js"
// One machine's files, as the Files window and a Room's Files view show them: a navigator and the viewer, in the Finder's
// layouts or the editor's tree and tabs. What is shown comes from the machine's model; what the person has open lives in
// `state`, which belongs to the window, so switching view or machine does not lose it.
import { memo, useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type Dispatch, type KeyboardEvent, type ReactNode } from "react"
import { plainFailureText, type KernelId, type Store } from "@chariox/terminal-domain"
import { detectFormat, FileMissing, filesFolderSyncsResource, finishedTransferStates, filesHomeResource, filesTransfersResource, type FileEntry, type FilesRegistryApi, type FolderSync } from "@chariox/terminal-domain/files"

import { ActionControl } from "../../action-control.js"
import { Icon } from "../../icon.js"
import { reportUiError } from "../../ui-error.js"
import { useFilesEnvCommands } from "../../ui-actions/files-env-commands.js"
import { useStore } from "../../use-store.js"
import { useHolders, useResource } from "../../data/use-resource.js"
import { useKeyedAction } from "../../data/use-action.js"
import { LoadingMark } from "../../loading-mark.js"
import { inventoryTableStyles } from "../../table-styles.js"
import { FilesColumns } from "./files-columns.js"
import type { DetectFormat } from "./files-format.js"
import { abortDeviceTransfer, type DeviceTransfer } from "./files-device-transfers.js"
import type { EntryContext, PickEvent } from "./files-entry.js"
import { FileViewer, type PreviewTarget } from "./file-viewer.js"
import { FilesIcons, FilesList } from "./files-list.js"
import { nameOf, parentOf, pathChain, trimSlash } from "./files-paths.js"
import { FilesConflictPopup, FilesContextMenu, FilesDragHint, FilesPanel, type MenuItem } from "./files-popups.js"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { filesStyles, phoneFilesStyles } from "./files-styles.js"

const filesHeadStyles = `${inventoryTableStyles}${filesStyles}${phoneFilesStyles}`
warmHeadStyle("files-browser", filesHeadStyles)
import { sameRow, type FilesAction, type FilesState, type FilesView } from "./files-state.js"
import { FilesLayouts, FilesToolbar } from "./files-toolbar.js"
import { FilesPathBar, FilesPathPlace } from "./files-path-bar.js"
import { activeFolderSync, FilesSyncPanel } from "./files-sync.js"
import { FilesTransferList, runningProgress, transferRows } from "./files-transfers.js"
import { defaultSplit, FilesSplitter } from "./files-splitter.js"
import { FilesTree } from "./files-tree.js"
import { useFilesActions } from "./use-files-actions.js"
import { useFilesDrag } from "./use-files-drag.js"
import { folderLoading, pendingFolder, useFolders } from "./use-folders.js"
import { cachedViewMarks } from "../../../platform/os-view-cache-window.js"

export interface FilesBrowserProps {
  readonly registry: FilesRegistryApi
  readonly kernel: { readonly id: KernelId; readonly name: string }
  /** The machine chooser of the Files window; a Room's view has none. */
  readonly picker: ReactNode
  /** A machine's name for the transfer list. */
  readonly names: (id: KernelId) => string
  /** Other paired machine names available to sync folders with (never raw kernel IDs). */
  readonly peerMachines?: readonly string[]
  /** Resolves a picked display name to a kernel-resolvable peer ref when Cloud disambiguated or renamed the machine. */
  readonly resolvePeer?: (machineName: string) => string
  readonly state: FilesState
  readonly dispatch: Dispatch<FilesAction>
  /** The uploads and downloads of the window; the window keeps them, not this view, so another view of the tile cannot drop their progress, cancel or failure. */
  readonly device: Store<readonly DeviceTransfer[]>
  /** Where a machine the window has not shown yet opens: a Room's workspace; null is the home folder. */
  readonly start: string | null
  /** A file to show from outside the window (a path in a transcript). */
  readonly request: { readonly path: string; readonly line: number | null; readonly nonce: number; readonly view?: FilesView } | null
  readonly detect?: DetectFormat
  /** Where the window puts the line between the list and the preview, as the list's share of the width: the window's remembered one, and how to remember a new one. */
  readonly split?: { readonly ratio: number | null; readonly set: (ratio: number) => void }
  /** The browser is a window of its own: the page's first paint caches it and drops the copy once the folder is drawn. */
  readonly ownWindow?: boolean
}

const isTyping = (target: EventTarget | null) => (target as Element | null)?.closest?.("input, textarea, select, [contenteditable=true]") != null
const hasSelectedText = () => (document.getSelection()?.toString() ?? "") !== ""
/** The text selected inside the viewer, or "" when the selection is elsewhere. */
function selectedInViewer(viewer: Element): string {
  const selection = document.getSelection()
  return selection && !selection.isCollapsed && selection.rangeCount > 0 && viewer.contains(selection.getRangeAt(0).commonAncestorContainer) ? selection.toString() : ""
}

const emptyFolderSyncs: readonly FolderSync[] = []

export const FilesBrowser = memo(function FilesBrowser({ registry, kernel, picker, names, peerMachines = [], resolvePeer, state, dispatch, device, start, request, detect = detectFormat, split, ownWindow = false }: FilesBrowserProps) {
  useHeadStyle("files-browser", filesHeadStyles)
  const phone = useCompact()
  const [locations, setLocations] = useState(false)
  const [previewTarget, setPreviewTarget] = useState<PreviewTarget | null>(null)
  const files = useMemo(() => registry.forKernel(kernel.id), [registry, kernel.id])
  const reportTarget = useCallback((target: PreviewTarget | null) => {
    setPreviewTarget(target)
    if (target) dispatch({ type: "previewSelection", kernel: target.files.kernelId, path: target.path, disposition: !target.kind ? "remove" : phone ? "select" : "restore", ...(target.observed ? { observed: target.observed } : {}) })
  }, [dispatch, phone])
  const home = useResource(filesHomeResource, kernel.id, undefined)
  const machine = state.machines[kernel.id]
  const actions = useFilesActions(registry, files, kernel.id, device)
  const clipboard = useStore(registry.clipboard)
  const folderSyncsState = useResource(filesFolderSyncsResource, kernel.id, undefined)
  const folderSyncs = folderSyncsState.state === "data" ? folderSyncsState.data : emptyFolderSyncs
  const transferHolders = useHolders(filesTransfersResource)
  const jobs = useMemo(() => {
    const flat = transferHolders.flatMap(holder => holder.data)
    return flat.length > 1 ? flat.sort((a, b) => b.startedMs - a.startedMs) : flat
  }, [transferHolders])
  const local = useStore(device)
  const root = useRef<HTMLDivElement>(null)
  const upload = useRef<HTMLInputElement>(null)
  const [pasteButton, setPasteButton] = useState<HTMLButtonElement | null>(null)
  const [transfersButton, setTransfersButton] = useState<HTMLButtonElement | null>(null)
  const [transfersAnchor, setTransfersAnchor] = useState<HTMLElement | null>(null)
  const [syncAnchor, setSyncAnchor] = useState<HTMLElement | null>(null)
  // `text` is what the person selected in the preview: the menu of a read-only text offers only what works on it.
  const [menu, setMenu] = useState<{ readonly kernel: KernelId; readonly x: number; readonly y: number; readonly entry: FileEntry | null; readonly text?: string } | null>(null)
  const splitHost = useRef<HTMLDivElement>(null)
  // While the line is dragged the share is local; the window is told where it ended.
  const [dragged, setDragged] = useState<number | null>(null)
  const listShare = dragged ?? split?.ratio ?? defaultSplit
  const [startRefusal, setStartRefusal] = useState<string | null>(null)
  const [typingPath, setTypingPath] = useState(false)

  // A machine opens in the folder it was asked for, else its home: the one the layer remembers at once, else the one the kernel names. One the window already showed keeps its folder.
  const rememberedHome = home.state === "data" ? trimSlash(home.data.path) : null
  useEffect(() => {
    if (machine) return
    if (!start && rememberedHome) { dispatch({ type: "start", kernel: kernel.id, folder: rememberedHome }); return }
    let live = true
    setStartRefusal(null)
    void (start ? Promise.resolve(start) : files.home()).then(folder => { if (live) dispatch({ type: "start", kernel: kernel.id, folder }) }, error => { if (live) { reportUiError("files.home", error); setStartRefusal(plainFailureText(error, "This folder could not be opened.")) } })
    return () => { live = false }
  }, [files, machine === undefined, start, rememberedHome])
  // The kernel keeps the jobs after a window closes: a window that opens lists them again. Uploads and downloads belong to the window that started them.
  useEffect(() => { void files.refreshTransfers().catch(error => reportUiError("files.transfers", error)) }, [files])
  useEffect(() => { void files.refreshFolderSyncs().catch(() => { /* older kernels without folder sync stay quiet */ }) }, [files])
  // A request is shown once, when it arrives; the window's state remembers which one that was, so drawing the view again later does not reopen it.
  useEffect(() => {
    if (!request || !machine || request.nonce <= state.request) return
    // The kernel says what the path is: a folder opens in the Finder, a file in the viewer, and a path that is gone is told in the viewer.
    let live = true
    const { path, line, nonce, view } = request
    void files.stat(path).then(info => live && dispatch(info.kind === "directory" ? { type: "enter", kernel: kernel.id, folder: info.path, request: nonce } : { type: "reveal", kernel: kernel.id, path: info.path, line, request: nonce, ...(view ? { view } : {}) }),
      error => { if (live) dispatch(error instanceof FileMissing ? { type: "show", kernel: kernel.id, path, request: nonce } : { type: "reveal", kernel: kernel.id, path, line, request: nonce, ...(view ? { view } : {}) }) })
    return () => { live = false }
  }, [request, files, kernel.id, state.request, machine === undefined, dispatch])

  const rawFolder = machine?.folder ?? (!start ? rememberedHome : null)
  const folder = rawFolder === null ? null : trimSlash(rawFolder)
  const columns = !phone && folder !== null && state.view === "finder" && state.mode === "columns" ? pathChain(folder) : []
  const tree = !phone && state.view === "editor" && folder !== null ? [machine?.treeRoot ?? folder, ...(machine?.expanded ?? [])] : []
  const paths = folder === null ? [] : [...new Set([...columns, ...tree, folder])]
  const reads = useFolders(files, paths)
  const current = (folder === null ? undefined : reads.get(folder)) ?? pendingFolder
  // The cached rows can belong to any of the columns or the expanded folders in the tree.
  const drawn = folder !== null ? paths.every(path => !folderLoading(reads.get(path)!)) : startRefusal !== null
  // The first picture of a machine's folders comes whole: one mark until every column is read, never a mark in each of them, and the path with them.
  // If the current folder already has a remembered or loaded listing (e.g. reload on an offline machine or slow ancestor), draw it at once instead of spinning forever.
  const pictured = useRef<string | null>(null)
  if (folder !== null && (drawn || current.listing !== null)) pictured.current = kernel.id
  useEffect(() => {
    if (!request?.view || request.nonce !== state.request || !current.listing) return
    const entries = root.current?.querySelectorAll<HTMLElement>("[data-files-entry][aria-selected=true]")
    Array.from(entries ?? []).find(entry => entry.dataset.filesEntry === request.path)?.scrollIntoView?.({ block: "nearest" })
  }, [request, state.request, current.listing])
  const entriesByPath = useMemo(() => {
    const entries = current.listing?.entries
    if (!entries?.length) return null
    const map = new Map<string, FileEntry>()
    for (const entry of entries) if (!map.has(entry.path)) map.set(entry.path, entry)
    return map
  }, [current.listing])
  const entryOf = (path: string) => entriesByPath?.get(path) ?? files.cached(parentOf(path))?.entries.find(entry => entry.path === path)
  // A file can be opened by path even when its parent directory cannot be listed.
  const identity = previewTarget?.files === files && previewTarget.path === machine?.active ? previewTarget : null
  const listed = machine?.active ? entryOf(machine.active) : undefined
  const target = identity?.kind && (!listed || listed.kind === identity.kind) ? identity : null
  const chosenRow = machine?.chosenRow
  const confirmedRow = sameRow(chosenRow, listed) && sameRow(chosenRow, identity?.observed)
  const menuEntry = menu?.entry
  const menuExpired = menu && (menu.kernel !== kernel.id || (menuEntry && (
    !sameRow(entryOf(menuEntry.path), menuEntry) ||
    (identity?.path === menuEntry.path && !identity.kind && (menuEntry.kind === "file" || menuEntry.kind === "symlink"))
  )))
  useEffect(() => { if (menuExpired) setMenu(null) }, [menuExpired])
  const selection = phone && machine?.active ? (target ? [target.path] : []) : machine?.selection ?? []
  const selectionSet = useMemo(() => new Set(selection), [selection])
  // A refresh suspends actions on the entire selected group without changing the selection.
  const canActOn = (paths: readonly string[]) => {
    const active = machine?.active
    return !active || !paths.includes(active) || (chosenRow ? confirmedRow : !!target)
  }
  const targets = !phone && !selection.length && target ? [target.path] : canActOn(selection) ? selection : []
  const transferItems = (paths: readonly string[]) => canActOn(paths) ? actions.items(paths) : []
  const clipboardItems = transferItems(targets)
  const only = targets.length === 1 ? targets[0] : null
  const singleFile = only && (identity?.path === only ? (identity.readable ? identity.kind : null) : entryOf(only)?.kind) === "file" ? only : null
  const cut = useMemo(() => new Set(clipboard?.mode === "cut" ? clipboard.items.filter(item => item.kernelId === kernel.id).map(item => item.path) : []), [clipboard, kernel.id])
  const rows = transferRows(jobs, local, names)

  const go = (to: string) => {
    dispatch({ type: "go", kernel: kernel.id, folder: to })
    if (phone) dispatch({ type: "clearActive", kernel: kernel.id })
  }
  const replacementRow = listed && (listed.kind === "directory" || listed.kind === "other") ? listed : null
  const select = (path: string, how: "replace" | "toggle" | "range" | "confirm", order: readonly string[], explicit = true) => {
    const row = explicit && replacementRow && (replacementRow.path === path || how === "range" && order.includes(replacementRow.path)) ? replacementRow : null
    dispatch({ type: "select", kernel: kernel.id, path, how, order, ...(row ? { row: { path: row.path, revision: row.revision, kind: row.kind } } : {}) })
  }
  const show = (entry: FileEntry) => {
    if (machine && parentOf(entry.path) !== machine.folder) go(parentOf(entry.path))
    select(entry.path, "replace", [])
    dispatch({ type: "open", kernel: kernel.id, path: entry.path })
  }
  const pick = (entry: FileEntry, event: PickEvent, order: readonly string[]) => {
    const how = event.shiftKey ? "range" : event.ctrlKey || event.metaKey ? "toggle" : "replace"
    if (how !== "replace") { select(entry.path, how, order); return }
    if (entry.kind === "directory") {
      if (state.view === "editor") { go(entry.path); dispatch({ type: "toggle", kernel: kernel.id, folder: entry.path }) }
      else if (state.mode === "columns") { go(entry.path); dispatch({ type: "clearActive", kernel: kernel.id }) }
      select(entry.path, "replace", order)
    } else if (entry.kind === "file" || entry.kind === "symlink") show(entry)
    else select(entry.path, "replace", order)
  }
  const open = (entry: FileEntry) => {
    if (entry.kind === "directory") { if (phone || state.view === "finder") go(entry.path) } else if (entry.kind !== "other") show(entry)
  }
  const drag = useFilesDrag({ kernelId: kernel.id, machineName: kernel.name, folder, host: root, selection, select: path => select(path, "replace", []), items: transferItems, transfer: actions.drop, upload: actions.upload })
  const context: EntryContext = { selected: selectionSet, cut, pick, open, drag, menu: (entry, x, y) => {
    if (!selectionSet.has(entry.path)) select(entry.path, "replace", [])
    else if (replacementRow?.path === entry.path) select(entry.path, "confirm", [])
    setMenu({ kernel: kernel.id, x, y, entry })
  } }

  const copy = () => actions.copy(clipboardItems)
  const cutSelection = () => actions.cut(clipboardItems)
  const trash = (paths: readonly string[]) => { void actions.trash(paths, gone => dispatch({ type: "forget", kernel: kernel.id, paths: gone })) }
  const paste = (into = folder) => { if (into) void actions.paste(into) }
  const download = (path: string | null = singleFile) => { if (path) void actions.download(path) }
  // A typed path that leads nowhere keeps the field, with the reason in the notice; one that leads somewhere ends it.
  // Each typed path is one attempt with its own run: closing the field ends it, so the machine's late answer neither moves the
  // window nor shows a notice, and a new attempt never waits behind a cancelled one.
  const typedAttempt = useRef(0)
  const goToTyped = useKeyedAction("files.go-to", (_typed: string, attempt: number) => String(attempt), async (typed: string, attempt: number) => {
    if (!folder) return
    const info = await actions.reach(typed, folder, () => attempt === typedAttempt.current)
    if (!info) return
    if (info.kind === "directory") go(info.path)
    else dispatch({ type: "reveal", kernel: kernel.id, path: info.path })
    setTypingPath(false)
    root.current?.focus()
  })
  const uploadFiles = (list: readonly File[]) => { if (folder && list.length) actions.upload(list, folder) }

  useFilesEnvCommands(root, "[data-files-window]", envelope => {
    const { command } = envelope
    if (command.kind === "filesView") {
      envelope.handled = true
      if (command.view) dispatch({ type: "view", kernel: kernel.id, view: command.view })
      if (command.mode) dispatch({ type: "mode", mode: command.mode })
      envelope.detail = { view: command.view ?? state.view, mode: command.mode ?? state.mode }
      return
    }
    if (command.kind === "filesNavigate") {
      envelope.handled = true
      if (!machine) { envelope.code = "files_not_ready"; envelope.message = "The Files window is still loading its starting folder."; return }
      const known = entryOf(command.path)
      const shouldOpen = command.open === true || (command.open !== false && known !== undefined && known.kind !== "directory")
      if (shouldOpen) {
        dispatch({ type: "reveal", kernel: kernel.id, path: command.path, ...(command.line !== undefined ? { line: command.line, request: state.request + 1 } : {}) })
        envelope.detail = { path: command.path, opened: true, ...(command.line !== undefined ? { line: command.line } : {}) }
      } else {
        go(command.path)
        envelope.detail = { folder: command.path }
      }
      return
    }
    if (command.kind === "filesTab") {
      envelope.handled = true
      if (!machine || !machine.tabs.includes(command.path)) {
        envelope.code = "tab_not_found"
        envelope.message = `No open Files editor tab "${command.path}".`
        return
      }
      dispatch({ type: command.action === "select" ? "open" : "closeTab", kernel: kernel.id, path: command.path })
      envelope.detail = { action: command.action, path: command.path }
      return
    }
    if (command.kind === "filesEntry") {
      envelope.handled = true
      if (command.action === "open") {
        const target = command.paths?.[0] ?? selection[0]
        if (!target) { envelope.code = "no_selection"; envelope.message = "No file or folder is selected; pass paths or select one first."; return }
        const known = entryOf(target)
        if (known?.kind === "directory") go(target)
        else dispatch({ type: "reveal", kernel: kernel.id, path: target })
        envelope.detail = { action: "open", path: target }
      } else if (command.action === "copy" || command.action === "cut") {
        const list = command.paths?.length ? command.paths : targets
        const items = transferItems(list)
        if (items.length === 0) { envelope.code = "no_selection"; envelope.message = `No files are selected to ${command.action}.`; return }
        if (command.action === "copy") actions.copy(items); else actions.cut(items)
        envelope.detail = { action: command.action, paths: list }
      } else if (command.action === "paste") {
        const into = command.folder ?? folder
        if (!clipboard) { envelope.code = "clipboard_empty"; envelope.message = "Nothing is in the Files clipboard to paste."; return }
        if (!into) { envelope.code = "no_folder"; envelope.message = "No folder is open to paste into."; return }
        envelope.pending = actions.paste(into).then(() => { envelope.detail = { action: "paste", folder: into } })
      } else if (command.action === "download") {
        const target = command.paths?.[0] ?? singleFile
        if (!target) { envelope.code = "no_file_selected"; envelope.message = "No file is selected or open to download."; return }
        download(target)
        envelope.detail = { action: "download", path: target }
      } else if (command.action === "trash") {
        const list = command.paths?.length ? command.paths : targets
        if (list.length === 0) { envelope.code = "no_selection"; envelope.message = "No files are selected to move to Trash."; return }
        envelope.pending = actions.trash(list, gone => dispatch({ type: "forget", kernel: kernel.id, paths: gone })).then(() => { envelope.detail = { action: "trash", paths: list, undo: true } })
      } else if (command.action === "undo_trash") {
        if (!actions.trashed) { envelope.code = "no_pending_trash"; envelope.message = "No recent move to Trash can be undone."; return }
        envelope.pending = actions.undoTrash().then(() => { envelope.detail = { action: "undo_trash", undone: true } })
      }
      return
    }
    if (command.kind === "filesConflict") {
      envelope.handled = true
      if (!actions.asking) { envelope.code = "no_conflict"; envelope.message = "No file conflict prompt is currently open."; return }
      if (command.choice === "cancel") actions.cancelAsking()
      else actions.answer(command.choice, command.all === true)
      envelope.detail = { choice: command.choice, ...(command.all ? { all: true } : {}) }
      return
    }
    if (command.kind === "filesTransfers") {
      envelope.handled = true
      if (command.action === "close") {
        setTransfersAnchor(null)
        envelope.detail = { open: false }
        return
      }
      if (command.action === "open" || command.action === "toggle") {
        if (command.action === "toggle" && transfersAnchor !== null) {
          setTransfersAnchor(null)
          envelope.detail = { open: false }
          return
        }
        if (rows.length === 0 || !transfersButton) {
          envelope.code = "no_transfers"
          envelope.message = "There are no file transfers to show."
          return
        }
        setTransfersAnchor(transfersButton)
        envelope.detail = { open: true, count: rows.length }
        return
      }
      const active = rows.filter(row => !finishedTransferStates.includes(row.state))
      const row = command.transferId
        ? active.find(candidate => candidate.id === command.transferId)
        : active.length === 1 ? active[0] : undefined
      if (!row) {
        envelope.code = command.transferId ? "transfer_not_found" : active.length > 1 ? "ambiguous_transfer" : "no_active_transfer"
        envelope.message = command.transferId
          ? `No running transfer "${command.transferId}".`
          : active.length > 1 ? "Several transfers are running; pass transfer_id." : "No file transfer is currently running."
        return
      }
      if (row.kernelId) {
        envelope.pending = registry.forKernel(row.kernelId).cancelTransfer(row.id).then(
          () => { envelope.detail = { cancelled: row.id } },
          error => { reportUiError("files.cancel", error); envelope.code = "cancel_failed"; envelope.message = error instanceof Error ? error.message : String(error) },
        )
      } else {
        abortDeviceTransfer(row.id)
        envelope.detail = { cancelled: row.id }
      }
    }
  })

  const onKeyDown = (event: KeyboardEvent) => {
    if (!machine || isTyping(event.target) || event.defaultPrevented) return
    const command = event.ctrlKey || event.metaKey
    // Ctrl+L, or Cmd+L on a Mac, as in a browser's address bar: the path bar becomes a field for a typed path.
    if (command && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "l" && !phone) { event.preventDefault(); setTypingPath(true); return }
    if (command && !event.altKey && !hasSelectedText()) {
      const key = event.key.toLowerCase()
      if (key === "c" || key === "x" || key === "v") { event.preventDefault(); if (key === "c") copy(); else if (key === "x") cutSelection(); else paste(); return }
    }
    // Delete, or Cmd+Backspace as on a Mac, moves what is selected to the Trash.
    if (!event.altKey && (event.key === "Delete" ? !command : event.key === "Backspace" && event.metaKey && !event.ctrlKey) && selection.length > 0) { event.preventDefault(); if (canActOn(selection)) trash(selection); return }
    if (command || event.altKey) return
    const only = selection.length === 1 ? entryOf(selection[0]!) : undefined
    if ((event.key === "ArrowDown" || event.key === "ArrowUp") && root.current) {
      // The entries as the person sees them: the column the selection is in, the list, the tiles or the tree.
      const columnOf = selection.length ? parentOf(selection.at(-1)!) : machine.folder
      const area = state.view === "editor" ? root.current.querySelector(".files-tree") : state.mode === "columns" ? [...root.current.querySelectorAll<HTMLElement>("[data-files-column]")].find(column => column.dataset.filesColumn === columnOf) : root.current.querySelector(".files-split-list")
      const order = [...(area?.querySelectorAll<HTMLElement>("[data-files-entry]") ?? [])].map(element => element.dataset.filesEntry!)
      const next = order[Math.max(0, Math.min(order.length - 1, order.indexOf(selection.at(-1) ?? "") + (event.key === "ArrowDown" ? 1 : -1)))]
      const target = next && entryOf(next)
      if (target) { event.preventDefault(); pick(target, event, order) }
    }
    else if (event.key === "Enter" && only) { event.preventDefault(); open(only) }
    else if (event.key === "Backspace" && machine.folder !== "/") { event.preventDefault(); go(parentOf(machine.folder)) }
  }
  const menuItems = (entry: FileEntry | null, text?: string): readonly MenuItem[] => {
    if (text) return [{ id: "copy-text", label: "Copy", run: () => void navigator.clipboard.writeText(text).catch(error => reportUiError("files.copy-text", error)) }]
    const paths = entry ? selectionSet.has(entry.path) ? selection : [entry.path] : []
    const disabled = !canActOn(paths)
    const items = transferItems(paths)
    const into = entry?.kind === "directory" && paths.length === 1 ? entry.path : folder
    return [
      ...(entry ? [{ id: "open", label: "Open", disabled: disabled || entry.kind === "other", run: () => open(entry) }] : []),
      ...(entry ? [{ id: "copy", label: "Copy", disabled: !items.length, run: () => actions.copy(items) }, { id: "cut", label: "Cut", disabled: !items.length, run: () => actions.cut(items) }] : []),
      { id: "paste", label: "Paste", disabled: clipboard === null || into === null, run: () => paste(into) },
      ...(entry ? [{ id: "download", label: "Download", disabled: disabled || entry.kind !== "file" || paths.length !== 1 || (identity?.path === entry.path && !identity.readable), run: () => download(entry.path) }] : []),
      ...(entry ? [{ id: "trash", label: "Move to Trash", disabled, run: () => trash(paths) }] : []),
    ]
  }

  // A watch ends when its file disappears. Choosing the recovered row observes the new entry.
  const viewerKey = chosenRow ? JSON.stringify([kernel.id, chosenRow.path, chosenRow.revision]) : kernel.id
  const viewer = machine?.active ? <FileViewer key={viewerKey} confirmRow={!!chosenRow} files={files} path={machine.active} line={machine.line} request={state.request} onTarget={reportTarget} detect={detect} download={file => void actions.download(file.path, file.name)} /> : null
  const body = folder === null ? (startRefusal ? <p className="files-refusal" role="alert">{startRefusal}</p> : <LoadingMark />)
    : phone ? <PhoneFiles key={kernel.id} folder={folder} active={machine?.active ?? null} read={current} context={context} viewer={viewer} restore={place => {
        if (place.active) {
          dispatch({ type: "show", kernel: kernel.id, path: place.active, folder: place.folder, restoreSelection: true })
          return
        }
        go(place.folder)
        const previous = place.folder === folder ? target?.path : folder
        if (previous && parentOf(previous) === place.folder) select(previous, "replace", [], false)
      }} />
    : state.view === "editor" ? <div className="files-editor">
      <div className="files-tree-pane"><FilesTree reads={reads} root={machine?.treeRoot ?? folder} expanded={machine?.expanded ?? []} context={context} /></div>
      <div className="files-editor-main">
        {machine?.tabs.length ? <div className="room-view-tabs files-tabs" role="tablist" aria-label="Open files">
          {machine.tabs.map(path => <div key={path} className={`window-tab${machine.active === path ? " active" : ""}`}>
            <ActionControl action="files.tab"><button type="button" className="window-tab-main" role="tab" aria-selected={machine.active === path} data-files-tab={path} title={path} onClick={() => dispatch({ type: "open", kernel: kernel.id, path })}><span>{nameOf(path)}</span></button></ActionControl>
            <ActionControl action="files.tab"><ToolbarButton className="window-tab-action window-tab-close" label={`Close ${nameOf(path)}`} onClick={() => dispatch({ type: "closeTab", kernel: kernel.id, path })}><Icon name="close" /></ToolbarButton></ActionControl>
          </div>)}
        </div> : null}
        <div className="files-viewer-pane">{viewer}</div>
      </div>
    </div>
    : state.mode === "columns" ? pictured.current !== kernel.id ? <LoadingMark /> : <FilesColumns chain={columns} reads={reads} active={machine?.active ?? null} context={context} viewer={viewer} />
    : <div ref={splitHost} className="files-split" style={viewer ? { "--files-list-share": `${listShare * 100}%` } as CSSProperties : undefined}>
      <div className="files-split-list">{state.mode === "list" ? <FilesList current={current} context={context} /> : <FilesIcons current={current} context={context} />}</div>
      {viewer ? <><FilesSplitter host={splitHost} ratio={listShare} change={setDragged} commit={ratio => { split?.set(ratio); setDragged(null) }} /><div className="files-viewer-pane">{viewer}</div></> : null}
    </div>

  const currentSync = useMemo(() => activeFolderSync(folderSyncs, folder), [folderSyncs, folder])
  const showSyncControl = currentSync !== null || folderSyncs.length > 0 || (folder !== null && peerMachines.length > 0)

  return <div ref={root} className="files-window" tabIndex={-1} data-files-window {...(ownWindow ? cachedViewMarks("files", drawn) : {})} data-files-view={state.view} data-files-finder-mode={state.mode} onKeyDown={onKeyDown}>
    <FilesToolbar phoneMenu={phone ? <ActionControl action="files.navigate"><ToolbarButton className="workflow-settings-button" data-phone-service-menu label="Files navigation" onClick={() => setLocations(true)}><Icon name="folder" /></ToolbarButton></ActionControl> : null} picker={picker} view={state.view} mode={state.mode} setView={view => dispatch({ type: "view", kernel: kernel.id, view })} setMode={mode => dispatch({ type: "mode", mode })}
      canCopy={clipboardItems.length > 0} canPaste={clipboard !== null && folder !== null} canDownload={singleFile !== null}
      copy={copy} cut={cutSelection} paste={() => paste()} download={() => download()} upload={() => upload.current?.click()} pasteRef={setPasteButton} transfersRef={setTransfersButton}
      activeSync={currentSync} showSyncControl={showSyncControl} syncOpen={syncAnchor !== null} toggleSync={button => { setSyncAnchor(anchor => { const opening = anchor === null; if (opening) void files.refreshFolderSyncs().catch(() => { /* older kernels without folder sync stay quiet */ }); return opening ? button : null }) }}
      hasTransfers={rows.length > 0} progress={runningProgress(rows)} transfersOpen={transfersAnchor !== null} toggleTransfers={button => setTransfersAnchor(anchor => anchor ? null : button)} />
    {phone && locations && <Overlay label="Files navigation" className="phone-files-navigation" deferFocus="after-transition" onClose={() => setLocations(false)}>
      {picker}
      {(folder || startRefusal) && <nav aria-label="Folders">{pathChain(folder ?? "/").map(path => <ActionControl key={path} action="files.navigate"><NavRowButton className="nav-row-primary" aria-current={path === folder ? "location" : undefined} onClick={() => {
        if (folder) go(path)
        else dispatch({ type: "start", kernel: kernel.id, folder: path })
        setLocations(false)
      }}><Icon name="folder" /><span>{path}</span></NavRowButton></ActionControl>)}</nav>}
      <FilesLayouts phone view={state.view} mode={state.mode} setView={view => { dispatch({ type: "view", kernel: kernel.id, view }); setLocations(false) }} setMode={mode => { dispatch({ type: "mode", mode }); setLocations(false) }} />
      {state.view === "editor" && machine?.tabs.map(path => <div key={path} className="phone-file-row">
        <ActionControl action="files.tab"><OpenArea data-files-tab={path} onClick={() => { dispatch({ type: "reveal", kernel: kernel.id, path }); setLocations(false) }}>{nameOf(path)}</OpenArea></ActionControl>
        <ActionControl action="files.tab"><ToolbarButton label={`Close ${nameOf(path)}`} onClick={() => dispatch({ type: "closeTab", kernel: kernel.id, path, followActive: true })}><Icon name="close" /></ToolbarButton></ActionControl>
      </div>)}
    </Overlay>}
    <FileInput ref={upload} multiple hidden data-files-upload-input onChange={event => { uploadFiles([...(event.target.files ?? [])]); event.target.value = "" }} />
    <>
      {phone ? null : folder && (drawn || pictured.current === kernel.id) ? <FilesPathBar folder={folder} go={go} drag={drag} typing={typingPath} setTyping={typing => { setTypingPath(typing); if (!typing) { typedAttempt.current++; actions.dismiss() } }} goTo={typed => void goToTyped.run(typed, ++typedAttempt.current)} refocus={() => root.current?.focus()} /> : <FilesPathPlace />}
      <div className="files-body" data-files-drop={folder !== null && drag.over === folder ? "" : undefined} {...drag.target(null)}
        onContextMenu={event => {
          if (event.defaultPrevented || !machine) return
          event.preventDefault()
          // The preview cannot be pasted into: over it the menu is Copy for a selected text, and there is none without one.
          const viewer = (event.target as Element).closest("[data-files-viewer]")
          if (!viewer) { setMenu({ kernel: kernel.id, x: event.clientX, y: event.clientY, entry: null }); return }
          const text = selectedInViewer(viewer)
          if (text) setMenu({ kernel: kernel.id, x: event.clientX, y: event.clientY, entry: null, text })
        }}>
        {body}
      </div>
      {actions.notice ? <p className="files-notice" role="alert">{actions.notice}</p> : null}
      {actions.trashed ? <p className="files-notice files-trashed" role="status" data-files-trashed>Moved to Trash{actions.trashed.kernelId !== kernel.id ? ` on ${names(actions.trashed.kernelId)}` : ""} <ActionControl action="files.entry"><ActionButton kind="ghost" compact data-files-undo onClick={() => void actions.undoTrash()}>Undo</ActionButton></ActionControl></p> : null}
    </>
    {drag.hint && root.current ? <FilesDragHint host={root.current} {...drag.hint} /> : null}
    {menu && !menuExpired && root.current ? <FilesContextMenu host={root.current} at={menu} label={menu.entry?.name ?? "Files"} items={menuItems(menu.entry, menu.text)} close={() => setMenu(null)} /> : null}
    {actions.asking && pasteButton ? <FilesConflictPopup key={actions.asking.index} anchor={pasteButton} name={actions.asking.names[actions.asking.index]!.name} several={actions.asking.names.length > 1} choose={actions.answer} close={actions.cancelAsking} /> : null}
    {syncAnchor && showSyncControl ? <FilesPanel anchor={syncAnchor} sheet="content" revision={`${folder ?? ""}:${folderSyncs.length}:${currentSync?.state ?? ""}:${currentSync?.conflicts.length ?? 0}:${currentSync?.peers.map(p => `${p.state}:${p.error ?? ""}`).join("|") ?? ""}`} close={() => setSyncAnchor(null)} data-files-sync-popover="">
      <FilesSyncPanel
        folder={folder}
        activeSync={currentSync}
        syncs={folderSyncs}
        peerMachines={peerMachines}
        createSync={async input => {
          await files.createFolderSync({
            ...input,
            machines: input.machines.map(target => ({
              ...target,
              machine: resolvePeer ? resolvePeer(target.machine) : target.machine,
            })),
          })
        }}
        setPaused={async (syncId, paused) => { await files.setFolderSyncPaused(syncId, paused) }}
        removeSync={async syncId => { await files.removeFolderSync(syncId) }}
        openFolder={path => { setSyncAnchor(null); go(path) }}
        revealFile={path => { setSyncAnchor(null); dispatch({ type: "reveal", kernel: kernel.id, path, line: null, request: state.request + 1 }) }}
        keepConflict={async (conflictPath, originalName) => {
          const targetFolder = parentOf(conflictPath)
          await files.startTransfer({ sourceKernel: kernel.id, sourcePath: conflictPath, folder: targetFolder, name: originalName, conflict: "replace", move: true })
          dispatch({ type: "forget", kernel: kernel.id, paths: [conflictPath] })
          await files.refresh(targetFolder).catch(() => {})
          await files.refreshFolderSyncs().catch(() => {})
        }}
        trashConflict={async conflictPath => {
          await actions.trash([conflictPath], gone => dispatch({ type: "forget", kernel: kernel.id, paths: gone }))
        }}
        close={() => setSyncAnchor(null)}
      />
    </FilesPanel> : null}
    {transfersAnchor && rows.length > 0 ? <FilesPanel anchor={transfersAnchor} revision={rows.length} close={() => setTransfersAnchor(null)} data-files-transfers-panel=""><FilesTransferList rows={rows} cancel={row => { if (row.kernelId) void registry.forKernel(row.kernelId).cancelTransfer(row.id).catch(error => reportUiError("files.cancel", error)); else abortDeviceTransfer(row.id) }} /></FilesPanel> : null}
  </div>
})
