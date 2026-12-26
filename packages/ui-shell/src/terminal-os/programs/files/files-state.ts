// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a Files window remembers, and nothing else: the view, the folder, what is selected and what is open. The kernel's
// listings are not copied here; the window asks for them again when it needs them. A window holds one MachineState per
// machine, so switching machines and back returns to the folder the person left.
import type { FilesLocation } from "@chariox/terminal-os-model"
import type { FileInfo, KernelId } from "@chariox/terminal-domain"
import { foldersBetween, isWithin, parentOf } from "./files-paths.js"

export type FilesView = FilesLocation["view"]
export type FinderMode = FilesLocation["mode"]

export type ShownLine = { readonly number: number; readonly request: number }

export type RowIdentity = Pick<FileInfo, "path" | "kind" | "revision">
export const sameRow = (a: RowIdentity | null | undefined, b: RowIdentity | null | undefined) =>
  !!a && !!b && a.path === b.path && a.kind === b.kind && a.revision === b.revision

export interface MachineState {
  /** The folder the window shows. */
  readonly folder: string
  /** Where the editor's tree starts: the first folder, or the folder the person walked above it. */
  readonly treeRoot: string
  readonly expanded: readonly string[]
  readonly selection: readonly string[]
  /** An explicit choice of the listed replacement for the active preview. */
  readonly chosenRow: RowIdentity | null
  /** The history visit whose file selection still awaits the kernel. A later selection supersedes it. */
  readonly pendingSelection: string | null
  readonly anchor: string | null
  /** The file in the viewer: the Finder's preview, the editor's front tab. */
  readonly active: string | null
  /** The line a transcript's reference named in `active`, and the request that named it: a newer request scrolls there again. */
  readonly line: ShownLine | null
  /** The editor's open files, in the order they were opened. */
  readonly tabs: readonly string[]
}

export interface FilesState {
  readonly view: FilesView
  readonly mode: FinderMode
  readonly machines: Readonly<Record<string, MachineState>>
  /** The newest outside request (a path in a transcript) already shown; a request is shown once, however often the view is drawn. */
  readonly request: number
}

export const initialFilesState: FilesState = { view: "finder", mode: "columns", machines: {}, request: 0 }

export type FilesAction =
  | { readonly type: "view"; readonly kernel: KernelId; readonly view: FilesView }
  | { readonly type: "mode"; readonly mode: FinderMode }
  /** The machine's first folder, once known; a machine already in the window keeps where it was. */
  | { readonly type: "start"; readonly kernel: KernelId; readonly folder: string }
  | { readonly type: "go"; readonly kernel: KernelId; readonly folder: string }
  /** A folder a transcript names: shown in the Finder, whichever view the window was in, with nothing open. `request` is the outside request this answers. */
  | { readonly type: "enter"; readonly kernel: KernelId; readonly folder: string; readonly request: number }
  | { readonly type: "select"; readonly kernel: KernelId; readonly path: string; readonly how: "replace" | "toggle" | "range" | "confirm"; readonly order: readonly string[]; readonly row?: RowIdentity }
  | { readonly type: "previewSelection"; readonly kernel: KernelId; readonly path: string; readonly disposition: "select" | "restore" | "remove"; readonly observed?: RowIdentity }
  /** A file goes to the viewer. In the Finder it replaces the previous one; in the editor it gets a tab. */
  | { readonly type: "open"; readonly kernel: KernelId; readonly path: string }
  | { readonly type: "closeTab"; readonly kernel: KernelId; readonly path: string; readonly followActive?: boolean }
  | { readonly type: "toggle"; readonly kernel: KernelId; readonly folder: string }
  /** The viewer shows nothing for a folder: choosing one in the Finder takes the preview away. */
  | { readonly type: "clearActive"; readonly kernel: KernelId }
  /** These paths (and what is inside them) left the machine's folders, for the Trash: nothing selected, open or shown from them stays. */
  | { readonly type: "forget"; readonly kernel: KernelId; readonly paths: readonly string[] }
  /** Shows a path in the viewer without leaving the folder: what a transcript names that is gone is told there. `request` is the outside request this answers. */
  | { readonly type: "show"; readonly kernel: KernelId; readonly path: string; readonly folder?: string; readonly restoreSelection?: boolean; readonly request?: number }
  /** Shows a file somewhere on the machine: its folder, the file selected and open. `request` is the outside request this answers. */
  | { readonly type: "reveal"; readonly kernel: KernelId; readonly path: string; readonly line?: number | null; readonly request?: number; readonly view?: FilesView }

const EMPTY_STRINGS: readonly string[] = []
export const freshMachineState = (folder: string): MachineState => ({ folder, treeRoot: folder, expanded: EMPTY_STRINGS, selection: EMPTY_STRINGS, chosenRow: null, pendingSelection: null, anchor: null, active: null, line: null, tabs: EMPTY_STRINGS })
const fresh = freshMachineState
export function restoreFilesState(place: FilesLocation | null): FilesState {
  if (!place) return initialFilesState
  const { kernel, folder, view, mode, treeRoot, expanded, active, tabs } = place
  return { view, mode, request: 0, machines: { [kernel]: { ...fresh(folder), treeRoot, expanded, active, tabs } } }
}

const withTab = (tabs: readonly string[], path: string) => tabs.includes(path) ? tabs : [...tabs, path]

function appendMissing(existing: readonly string[], additions: readonly string[]): readonly string[] {
  let out: string[] | null = null
  for (let i = 0; i < additions.length; i += 1) {
    const item = additions[i]!
    if (existing.includes(item) || (out !== null && out.includes(item))) continue
    if (out === null) out = [...existing]
    out.push(item)
  }
  return out ?? existing
}

function withoutString(list: readonly string[], value: string): readonly string[] {
  const idx = list.indexOf(value)
  if (idx < 0) return list
  const out: string[] = []
  for (let i = 0; i < list.length; i += 1) {
    if (list[i] !== value) out.push(list[i]!)
  }
  return out.length === 0 ? EMPTY_STRINGS : out
}

function isForgotten(path: string, paths: readonly string[]): boolean {
  for (let i = 0; i < paths.length; i += 1) {
    if (isWithin(path, paths[i]!)) return true
  }
  return false
}

function filterNotForgotten(list: readonly string[], paths: readonly string[]): readonly string[] {
  let out: string[] | null = null
  for (let i = 0; i < list.length; i += 1) {
    const item = list[i]!
    if (isForgotten(item, paths)) {
      if (out === null) out = list.slice(0, i)
    } else if (out !== null) {
      out.push(item)
    }
  }
  if (out === null) return list
  return out.length === 0 ? EMPTY_STRINGS : out
}

function changeMachine(state: FilesState, kernel: KernelId, change: (machine: MachineState) => MachineState): FilesState {
  const machine = state.machines[kernel]
  if (!machine) return state
  const next = change(machine)
  return next === machine ? state : { ...state, machines: { ...state.machines, [kernel]: next } }
}

const shownLine = (action: { readonly line?: number | null; readonly request?: number }): ShownLine | null => action.line && action.request !== undefined ? { number: action.line, request: action.request } : null

/** A folder outside the tree takes the tree's root with it, so the tree always shows the folder. */
const into = (machine: MachineState, folder: string): MachineState => ({ ...machine, folder, treeRoot: isWithin(folder, machine.treeRoot) ? machine.treeRoot : folder, selection: EMPTY_STRINGS, chosenRow: null, pendingSelection: null, anchor: null })

export function filesReducer(state: FilesState, action: FilesAction): FilesState {
  switch (action.type) {
    case "mode": return action.mode === state.mode ? state : { ...state, mode: action.mode }
    case "view": {
      const machine = state.machines[action.kernel]
      let nextMachine = machine
      if (machine && action.view === "editor" && machine.active) {
        const tabs = withTab(machine.tabs, machine.active)
        const expanded = appendMissing(machine.expanded, foldersBetween(machine.treeRoot, machine.active))
        if (tabs !== machine.tabs || expanded !== machine.expanded) {
          nextMachine = { ...machine, tabs, expanded }
        }
      }
      if (action.view === state.view && nextMachine === machine) return state
      return nextMachine && nextMachine !== machine
        ? { ...state, view: action.view, machines: { ...state.machines, [action.kernel]: nextMachine } }
        : { ...state, view: action.view }
    }
    case "start": return state.machines[action.kernel] ? state : { ...state, machines: { ...state.machines, [action.kernel]: fresh(action.folder) } }
    case "go": return changeMachine(state, action.kernel, machine => into(machine, action.folder))
    case "enter": return changeMachine({ ...state, view: "finder", request: action.request }, action.kernel, machine => ({ ...into(machine, action.folder), active: null, line: null }))
    case "select": return changeMachine(state, action.kernel, machine => {
      let selection: readonly string[] = [action.path]
      let anchor: string | null = action.path
      if (action.how === "toggle") {
        selection = machine.selection.includes(action.path) ? machine.selection.filter(path => path !== action.path) : [...machine.selection, action.path]
      } else if (action.how === "confirm") {
        selection = machine.selection
        anchor = machine.anchor
      } else if (action.how === "range" && machine.anchor) {
        const from = action.order.indexOf(machine.anchor), to = action.order.indexOf(action.path)
        if (from >= 0 && to >= 0) {
          selection = action.order.slice(Math.min(from, to), Math.max(from, to) + 1)
          anchor = machine.anchor
        }
      }
      const row = action.row ?? (action.how === "replace" ? null : machine.chosenRow)
      const chosenRow = row && row.path === machine.active && selection.includes(row.path) ? row : null
      return { ...machine, selection, chosenRow, pendingSelection: null, anchor }
    })
    case "previewSelection": {
      const machine = state.machines[action.kernel]
      if (!machine || machine.active !== action.path) return state
      if (sameRow(machine.chosenRow, action.observed)) return state
      if (action.disposition !== "remove" && !machine.chosenRow) {
        if (action.disposition === "restore" && machine.pendingSelection !== action.path) return state
        // A restored preview has no selection yet. A desktop selection can contain other rows.
        if (machine.selection.length) return state
        return changeMachine(state, action.kernel, current => ({ ...current, pendingSelection: null, selection: [action.path], anchor: action.path }))
      }
      if (machine.pendingSelection === null && !machine.selection.includes(action.path)) return state
      return changeMachine(state, action.kernel, current => ({ ...current, chosenRow: null, pendingSelection: null, selection: current.selection.filter(path => path !== action.path), anchor: current.anchor === action.path ? null : current.anchor }))
    }
    case "open": return changeMachine(state, action.kernel, machine => ({ ...machine, chosenRow: null, pendingSelection: null, active: action.path, line: null, tabs: state.view === "editor" ? withTab(machine.tabs, action.path) : machine.tabs }))
    case "closeTab": return changeMachine(state, action.kernel, machine => {
      const index = machine.tabs.indexOf(action.path)
      if (index < 0) return machine
      const tabs = withoutString(machine.tabs, action.path)
      if (machine.active !== action.path) return { ...machine, tabs }
      const active = tabs[index] ?? tabs[index - 1] ?? null
      const next = { ...machine, chosenRow: null, pendingSelection: null, active, tabs, line: null }
      if (!action.followActive) return next
      return { ...into(next, active ? parentOf(active) : next.folder), selection: active ? [active] : EMPTY_STRINGS, anchor: active }
    })
    case "toggle": return changeMachine(state, action.kernel, machine => ({ ...machine, expanded: machine.expanded.includes(action.folder) ? withoutString(machine.expanded, action.folder) : [...machine.expanded, action.folder] }))
    case "forget": {
      if (action.paths.length === 0) return state
      return changeMachine(state, action.kernel, machine => {
        // A folder that went to the Trash was the one on screen: the window shows the folder it was in.
        let folder: string | undefined
        for (let i = 0; i < action.paths.length; i += 1) {
          const forgotten = action.paths[i]!
          if (isWithin(machine.folder, forgotten)) { folder = forgotten; break }
        }
        const kept = folder === undefined ? machine : into(machine, parentOf(folder))
        const chosenRow = kept.chosenRow && isForgotten(kept.chosenRow.path, action.paths) ? null : kept.chosenRow
        const pendingSelection = kept.pendingSelection && isForgotten(kept.pendingSelection, action.paths) ? null : kept.pendingSelection
        const selection = filterNotForgotten(kept.selection, action.paths)
        const anchor = kept.anchor && isForgotten(kept.anchor, action.paths) ? null : kept.anchor
        const activeGone = kept.active !== null && isForgotten(kept.active, action.paths)
        const active = activeGone ? null : kept.active
        const line = activeGone ? null : kept.line
        const tabs = filterNotForgotten(kept.tabs, action.paths)
        const expanded = filterNotForgotten(kept.expanded, action.paths)
        if (
          kept === machine &&
          chosenRow === machine.chosenRow &&
          pendingSelection === machine.pendingSelection &&
          selection === machine.selection &&
          anchor === machine.anchor &&
          active === machine.active &&
          line === machine.line &&
          tabs === machine.tabs &&
          expanded === machine.expanded
        ) return machine
        return { ...kept, chosenRow, pendingSelection, selection, anchor, active, line, tabs, expanded }
      })
    }
    case "clearActive": return changeMachine(state, action.kernel, machine => machine.active === null ? machine : { ...machine, chosenRow: null, pendingSelection: null, active: null, line: null })
    case "show": return changeMachine({ ...state, request: action.request ?? state.request }, action.kernel, machine => {
      const shown = action.folder && action.folder !== machine.folder ? into(machine, action.folder) : machine
      return { ...shown, selection: EMPTY_STRINGS, chosenRow: null, pendingSelection: action.restoreSelection ? action.path : null, anchor: null, active: action.path, line: null, tabs: state.view === "editor" ? withTab(machine.tabs, action.path) : machine.tabs }
    })
    case "reveal": return changeMachine({ ...state, view: action.view ?? state.view, request: action.request ?? state.request }, action.kernel, machine => {
      const folder = parentOf(action.path), moved = into(machine, folder)
      return { ...moved, selection: [action.path], anchor: action.path, active: action.path, line: shownLine(action), tabs: (action.view ?? state.view) === "editor" ? withTab(machine.tabs, action.path) : machine.tabs, expanded: appendMissing(machine.expanded, foldersBetween(moved.treeRoot, action.path)) }
    })
  }
}
