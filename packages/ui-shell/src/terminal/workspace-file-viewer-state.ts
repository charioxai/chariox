// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  WorkspaceFileContent,
  WorkspacePanelState,
} from "./workspace-state.js"
import {
  sameWorkspaceData,
  workspaceFileContentComparable,
} from "./workspace-refresh-comparison.js"

export type WorkspaceFileViewerRefreshRequest = {
  readonly workspaceId: string
  readonly worktreeId: string
  readonly path: string
  readonly compareRef: string
  readonly knownFingerprint: string | null
}

export function normalizeWorkspaceFileViewerPath(path: string): string {
  return path.trim().replace(/^\/+|\/+$/g, "")
}

export function openWorkspaceFileViewerState(state: WorkspacePanelState, path: string): WorkspacePanelState | null {
  const normalizedPath = normalizeWorkspaceFileViewerPath(path)
  if (!normalizedPath) {
    return null
  }
  return {
    ...state,
    fileViewerOpen: true,
    fileViewerStatus: "loading",
    fileViewerMessage: "",
    fileViewerPath: normalizedPath,
    fileViewerContent: state.fileViewerContent?.path === normalizedPath
      ? state.fileViewerContent
      : null,
  }
}

export function closeWorkspaceFileViewerState(state: WorkspacePanelState): WorkspacePanelState {
  return {
    ...state,
    fileViewerOpen: false,
    fileViewerStatus: "idle",
    fileViewerMessage: "",
    fileViewerPath: "",
    fileViewerContent: null,
    actionDialog: null,
  }
}

export function workspaceFileViewerRefreshRequest(
  state: WorkspacePanelState,
  input: {
    readonly worktreeId: string
    readonly force?: boolean
  },
): WorkspaceFileViewerRefreshRequest | null {
  if (!state.fileViewerOpen) {
    return null
  }
  const workspaceId = state.directoryPath.trim()
  const worktreeId = input.worktreeId.trim()
  const path = state.fileViewerPath.trim()
  if (!workspaceId || !worktreeId || !path) {
    return null
  }
  return {
    workspaceId,
    worktreeId,
    path,
    compareRef: state.overview?.compare_ref || state.compareRef,
    knownFingerprint: input.force ? null : state.fileViewerContent?.fingerprint ?? null,
  }
}

export function beginWorkspaceFileViewerRefreshState(state: WorkspacePanelState): WorkspacePanelState {
  if (state.fileViewerContent) {
    return state
  }
  return {
    ...state,
    fileViewerStatus: "loading",
    fileViewerMessage: "loading file",
  }
}

export function workspaceFileViewerRequestStillCurrent(
  state: WorkspacePanelState,
  request: WorkspaceFileViewerRefreshRequest,
  currentWorktreeId: string,
): boolean {
  return state.fileViewerOpen
    && state.directoryPath.trim() === request.workspaceId
    && currentWorktreeId.trim() === request.worktreeId
    && state.fileViewerPath.trim() === request.path
    && (state.overview?.compare_ref || state.compareRef) === request.compareRef
}

export function workspaceFileViewerNotModifiedState(state: WorkspacePanelState): WorkspacePanelState {
  return {
    ...state,
    fileViewerStatus: state.fileViewerContent ? "ready" : "idle",
    fileViewerMessage: "",
  }
}

export function workspaceFileViewerContentState(
  state: WorkspacePanelState,
  content: WorkspaceFileContent,
): {
  readonly state: WorkspacePanelState
  readonly unchanged: boolean
} {
  return {
    state: {
      ...state,
      fileViewerStatus: "ready",
      fileViewerMessage: "",
      fileViewerContent: content,
    },
    unchanged: sameWorkspaceData(
      workspaceFileContentComparable(state.fileViewerContent),
      workspaceFileContentComparable(content),
    ),
  }
}

export function workspaceFileViewerRefreshFailedState(state: WorkspacePanelState, message: string): WorkspacePanelState {
  return {
    ...state,
    fileViewerStatus: state.fileViewerContent ? "stale" : "error",
    fileViewerMessage: message,
  }
}
