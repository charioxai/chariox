// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  WorkspaceSidebarPanelView,
  WorkspaceWorktreePickerView,
} from "../react/terminal/WorkspaceSidebarPanelMount.js"

type WorkspacePanelWorktreeRecord = {
  readonly path: string
  readonly branch?: string | null
  readonly label?: string | null
  readonly current?: boolean
}

type WorkspacePanelWorktreeOption = {
  readonly id: string
  readonly label: string
  readonly path: string
}

type WorkspacePanelWorktreeOptionState = {
  readonly worktrees: readonly WorkspacePanelWorktreeRecord[]
  readonly directoryPath: string
}

type WorkspacePanelWorktreeSelectionState = WorkspacePanelWorktreeOptionState & {
  readonly selectedWorktreeId: string
  readonly selectedWorktreePickerIndex: number
  readonly worktreePickerOpen: boolean
}

type WorkspacePanelWorktreeViewState = WorkspacePanelWorktreeSelectionState & {
  readonly worktreeStatus: string
}

type WorkspacePanelRepoLabelLaunchTarget = {
  readonly directory?: string | null
  readonly workspace_id?: string | null
  readonly workspace_label?: string | null
}

type WorkspacePanelRepoLabelSession = {
  readonly directory?: string | null
  readonly workspace_id?: string | null
  readonly workspace_label?: string | null
}

export function workspacePanelExistingWorktreeOptionId(path: string): string {
  return `existing:${path}`
}

export function workspacePanelSelectedWorktree(
  worktrees: readonly WorkspacePanelWorktreeRecord[],
  selectedId: string,
): WorkspacePanelWorktreeRecord | null {
  if (!selectedId) {
    return null
  }
  const path = selectedId.startsWith("existing:")
    ? selectedId.slice("existing:".length)
    : selectedId
  return worktrees.find((worktree) => worktree.path === path) ?? null
}

export function formatWorkspacePanelWorktreeLabel(worktree: WorkspacePanelWorktreeRecord): string {
  return worktree.label?.trim()
    || worktree.branch?.trim()
    || shortPathLabel(worktree.path)
}

export function shortPathLabel(path: string): string {
  const trimmed = path.trim()
  if (!trimmed) return ""
  const normalized = trimmed.replace(/[\\/]+$/, "")
  if (!normalized) return trimmed[0] ?? ""
  return normalized.split(/[\\/]+/).filter(Boolean).at(-1) ?? normalized
}

export function workspacePanelWorktreeOptions(state: WorkspacePanelWorktreeOptionState): WorkspacePanelWorktreeOption[] {
  const options = state.worktrees.map((worktree) => ({
    id: workspacePanelExistingWorktreeOptionId(worktree.path),
    label: formatWorkspacePanelWorktreeLabel(worktree),
    path: worktree.path,
  }))
  if (options.length) {
    return options
  }
  return state.directoryPath
    ? [{
        id: workspacePanelExistingWorktreeOptionId(state.directoryPath),
        label: shortPathLabel(state.directoryPath),
        path: state.directoryPath,
      }]
    : []
}

export function workspacePanelWorktreeButtonView(state: WorkspacePanelWorktreeViewState): WorkspaceSidebarPanelView["worktree"] {
  if (!state.directoryPath) {
    return { label: "select directory first", disabled: true, picker: false }
  }
  if (state.worktreeStatus === "loading" && state.worktrees.length === 0) {
    return { label: "loading worktrees", disabled: true, picker: false }
  }
  if (state.worktreeStatus === "error" && state.worktrees.length === 0) {
    return { label: "worktrees unavailable", disabled: true, picker: false }
  }
  const options = workspacePanelWorktreeOptions(state)
  const selected = options.find((option) => option.id === state.selectedWorktreeId) ?? options[0]
  return {
    label: selected?.label ?? "select worktree",
    disabled: false,
    picker: true,
  }
}

export function workspacePanelSelectedWorktreePickerIndex(
  state: WorkspacePanelWorktreeSelectionState,
  options = workspacePanelWorktreeOptions(state),
): number {
  if (!options.length) {
    return 0
  }
  const rawIndex = Number.isFinite(state.selectedWorktreePickerIndex)
    ? Math.trunc(state.selectedWorktreePickerIndex)
    : 0
  const boundedIndex = Math.max(0, Math.min(rawIndex, options.length - 1))
  if (state.worktreePickerOpen && Number.isFinite(state.selectedWorktreePickerIndex) && rawIndex >= 0) {
    return boundedIndex
  }
  const selectedIndex = options.findIndex((option) => option.id === state.selectedWorktreeId)
  return selectedIndex >= 0 ? selectedIndex : boundedIndex
}

export function workspacePanelWorktreePickerView(state: WorkspacePanelWorktreeSelectionState): WorkspaceWorktreePickerView | null {
  const options = workspacePanelWorktreeOptions(state)
  if (!options.length) {
    return null
  }
  const selectedIndex = workspacePanelSelectedWorktreePickerIndex(state, options)
  return {
    selectedIndex,
    options: options.map((option) => ({
      ...option,
      selected: option.id === state.selectedWorktreeId,
    })),
  }
}

export function workspacePanelSelectedWorktreePath(
  state: WorkspacePanelWorktreeSelectionState,
  options = workspacePanelWorktreeOptions(state),
): string {
  const selected = options.find((option) => option.id === state.selectedWorktreeId)
  return selected?.path || state.directoryPath
}

export function workspacePanelWorktreeIsMain(state: WorkspacePanelWorktreeOptionState, worktreePath: string): boolean {
  const normalized = worktreePath.trim()
  if (!normalized) {
    return false
  }
  const main = state.worktrees.find((worktree) => worktree.current) ?? state.worktrees[0]
  return normalized === state.directoryPath.trim()
    || (main?.current === true && main.path === normalized && main.path === state.directoryPath.trim())
}

export function workspacePanelRepoLabelForDirectory(
  directory: string,
  launchTarget: WorkspacePanelRepoLabelLaunchTarget | null | undefined,
  sessions: readonly WorkspacePanelRepoLabelSession[],
): string {
  if (!directory.trim()) {
    return ""
  }
  const launchLabel = launchTarget?.workspace_label?.trim()
  if ((launchTarget?.directory === directory || launchTarget?.workspace_id === directory) && launchLabel) {
    return launchLabel
  }
  const session = sessions.find((candidate) => candidate.directory === directory || candidate.workspace_id === directory)
  return session?.workspace_label?.trim() || ""
}
