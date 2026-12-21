// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  RuntimeSessionSummary,
  InventorySnapshot,
  WorkspaceWorktreeRecord,
} from "@chariox/kernel-transport/runtime-types"
import type { WorkspacePanelState } from "./workspace-state.js"
import {
  formatWorkspacePanelWorktreeLabel,
  shortPathLabel,
  workspacePanelExistingWorktreeOptionId,
  workspacePanelSelectedWorktree,
} from "./workspace-worktree-projection.js"

export type WorkspacePanelContext = {
  readonly key: string
  readonly directory: string
  readonly worktreeId: string
  readonly worktreeLabel: string
  readonly repoLabel: string
  readonly branchLabel: string
  readonly sessionId: string | null
  readonly agentId: string | null
  readonly agentWorking: boolean
}

type WorkspacePanelContextInput = {
  readonly sessionId: string | null
  readonly targetAgentId: string | null
  readonly sessions: readonly RuntimeSessionSummary[]
  readonly workspacePath: string
  readonly launchTarget: InventorySnapshot["launch_target"] | null | undefined
  readonly worktrees: readonly WorkspaceWorktreeRecord[]
  readonly selectedWorktreeId: string
  readonly agentHasActiveWork: (sessionId: string, agentId: string) => boolean
  readonly filesystemSelection?: { readonly machineId: string; readonly kernelId: string; readonly generation: number }
}

export function workspacePanelContext(input: WorkspacePanelContextInput): WorkspacePanelContext {
  const activeSession = input.sessionId
    ? input.sessions.find((session) => session.id === input.sessionId) ?? null
    : null
  const activeAgent = activeSession?.agents?.find((agent) => agent.id === input.targetAgentId)
    ?? activeSession?.agents?.[0]
    ?? null
  if (activeSession) {
    const directory = activeAgent?.directory?.trim()
      || activeAgent?.workspace_id?.trim()
      || activeSession.directory?.trim()
      || activeSession.workspace_id?.trim()
      || input.workspacePath
      || ""
    const worktreeId = activeAgent?.worktree_id?.trim()
      || activeSession.worktree_id?.trim()
      || directory
    const worktreeLabel = activeAgent?.worktree_label?.trim()
      || activeSession.worktree_label?.trim()
      || shortPathLabel(worktreeId)
    const repoLabel = activeAgent?.workspace_label?.trim()
      || activeSession.workspace_label?.trim()
      || input.launchTarget?.workspace_label?.trim()
      || ""
    return {
      key: `session:${activeSession.id}:${activeAgent?.id ?? ""}:${directory}:${worktreeId}`,
      directory,
      worktreeId,
      worktreeLabel,
      repoLabel,
      branchLabel: worktreeLabel || "branch",
      sessionId: activeSession.id,
      agentId: activeAgent?.id ?? null,
      agentWorking: activeAgent?.id ? input.agentHasActiveWork(activeSession.id, activeAgent.id) : false,
    }
  }

  const directory = input.workspacePath
    || input.launchTarget?.directory?.trim()
    || input.launchTarget?.workspace_id?.trim()
    || ""
  const selectedWorktree = workspacePanelSelectedWorktree(input.worktrees, input.selectedWorktreeId)
    ?? input.worktrees.find((worktree) => worktree.current)
    ?? input.worktrees[0]
  const worktreeId = selectedWorktree?.path
    ?? input.launchTarget?.worktree_id?.trim()
    ?? directory
  const worktreeLabel = selectedWorktree
    ? formatWorkspacePanelWorktreeLabel(selectedWorktree)
    : input.launchTarget?.worktree_label?.trim() || shortPathLabel(worktreeId)
  const selection = input.filesystemSelection
  const selectionKey = selection ? `:${selection.machineId}:${selection.kernelId}:${selection.generation}` : ""
  return {
    key: `workspace:${directory}:${worktreeId}${selectionKey}`,
    directory,
    worktreeId,
    worktreeLabel,
    repoLabel: input.launchTarget?.workspace_label?.trim() || "",
    branchLabel: worktreeLabel || "branch",
    sessionId: null,
    agentId: null,
    agentWorking: false,
  }
}

export function workspacePanelSyncFromContextState(
  state: WorkspacePanelState,
  context: WorkspacePanelContext,
): {
  readonly state: WorkspacePanelState
  readonly shouldRefresh: boolean
} {
  if (state.directoryEditing) {
    return { state, shouldRefresh: false }
  }
  if (state.manualOverride && state.sourceKey === context.key && state.directoryPath) {
    return { state, shouldRefresh: false }
  }
  if (state.sourceKey === context.key) {
    return { state, shouldRefresh: false }
  }
  return {
    state: {
      ...state,
      sourceKey: context.key,
      directoryPath: context.directory,
      directoryDraft: context.directory,
      directorySuggestions: [],
      directorySuggestionIndex: 0,
      directorySearchStatus: "idle",
      directorySearchMessage: "",
      selectedWorktreeId: context.worktreeId ? workspacePanelExistingWorktreeOptionId(context.worktreeId) : "",
      selectedWorktreePickerIndex: 0,
      worktreeStatus: context.directory ? "loading" : "idle",
      worktreeMessage: context.directory ? "loading worktrees" : "",
      worktreePickerOpen: false,
      overview: null,
      overviewStatus: context.directory ? "loading" : "idle",
      overviewMessage: context.directory ? "loading changes" : "",
      repoFilesStatus: "idle",
      repoFilesMessage: "",
      repoFileListings: {},
      repoFileExpandedPaths: [],
      repoFileLoadingPaths: [],
      fileViewerOpen: false,
      fileViewerStatus: "idle",
      fileViewerMessage: "",
      fileViewerPath: "",
      fileViewerContent: null,
      commitMessage: "",
      commitMessageEditedAt: 0,
      commitMenuOpen: false,
      forcePushConfirm: false,
      primaryGitAction: "commit-push",
      gitActionStatus: "idle",
      gitActionMessage: "",
      actionDialog: null,
      liveSyncStatus: context.sessionId ? "idle" : "error",
      liveSyncMessage: context.sessionId ? "" : "attach to a session to inspect workspace live sync",
      liveSyncLinkDraft: "shared",
      liveSync: null,
    },
    shouldRefresh: Boolean(context.directory),
  }
}
