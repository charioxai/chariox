// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { WorkspaceWorktreeRecord } from "@chariox/kernel-transport/runtime-types"

type WorkspacePanelTab = "changes" | "files"
type WorkspacePanelSearchStatus = "idle" | "loading" | "ready" | "empty" | "error"
type WorkspacePanelWorktreeStatus = "idle" | "loading" | "ready" | "stale" | "error"
type WorkspaceGitOverviewStatus = "idle" | "loading" | "ready" | "stale" | "error"
type WorkspaceRepoFilesStatus = "idle" | "loading" | "ready" | "stale" | "error"
type WorkspaceFileViewerStatus = "idle" | "loading" | "ready" | "stale" | "error"
type WorkspaceGitActionStatus = "idle" | "generating" | "running" | "error" | "success"
type WorkspaceLiveSyncRefreshStatus = "idle" | "loading" | "ready" | "error"
type WorkspaceGitPrimaryAction = "commit" | "push" | "force-push" | "commit-push"
type WorkspacePanelActionDialogKind = "create-worktree" | "delete-worktree"
type WorkspacePanelActionStatus = "idle" | "running" | "error" | "success"
type WorkspaceLiveSyncMode = "managed" | "tracked" | "unrestricted"
type WorkspaceLiveSyncFooterState = "off" | "managed" | "tracked" | "syncing" | "conflict" | "degraded"
type WorkspaceLiveSyncTargetState = "ready" | "degraded" | "conflict"
type WorkspaceLiveSyncDiagnosticView = "status" | "targets" | "conflicts" | "ignore"

type WorkspaceGitCompareRef = {
  readonly name: string
  readonly detail?: string | null
  readonly selected: boolean
}

type WorkspaceGitFileChange = {
  readonly path: string
  readonly status: string
  readonly additions: number
  readonly deletions: number
}

type WorkspaceGitChangeTotals = {
  readonly files: number
  readonly additions: number
  readonly deletions: number
}

export type WorkspaceGitOverview = {
  readonly workspace_id: string
  readonly worktree_id: string
  readonly repo_root?: string | null
  readonly repo_label?: string | null
  readonly branch?: string | null
  readonly compare_ref: string
  readonly compare_refs: readonly WorkspaceGitCompareRef[]
  readonly totals: WorkspaceGitChangeTotals
  readonly files: readonly WorkspaceGitFileChange[]
  readonly generated_at_ms: number
}

type WorkspaceRepoFileEntry = {
  readonly path: string
  readonly name: string
  readonly kind: string
  readonly changed: boolean
  readonly status?: string | null
  readonly additions: number
  readonly deletions: number
}

export type WorkspaceRepoFileListing = {
  readonly workspace_id: string
  readonly worktree_id: string
  readonly path_prefix: string
  readonly compare_ref: string
  readonly total_entries: number
  readonly truncated: boolean
  readonly entries: readonly WorkspaceRepoFileEntry[]
  readonly generated_at_ms: number
}

export type WorkspaceFileContent = {
  readonly workspace_id: string
  readonly worktree_id: string
  readonly path: string
  readonly name: string
  readonly language: string
  readonly mime: string
  readonly encoding: string
  readonly content_text?: string | null
  readonly content_base64?: string | null
  readonly size_bytes: number
  readonly mtime_ms: number
  readonly fingerprint: string
  readonly sha256?: string | null
  readonly truncated: boolean
  readonly status?: string | null
  readonly additions: number
  readonly deletions: number
  readonly compare_ref: string
  readonly generated_at_ms: number
}

type WorkspaceLiveSyncTargetStatus = {
  readonly link_id: string
  readonly link_name: string
  readonly user_id: string
  readonly machine_id: string
  readonly kernel_id: string
  readonly repo_root: string
  readonly branch?: string | null
  readonly repo_fingerprint?: string | null
  readonly status: WorkspaceLiveSyncTargetState
  readonly attached_at_ms: number
}

type WorkspaceLiveSyncGroupStatus = {
  readonly group_id: string
  readonly group_name: string
  readonly target_count: number
  readonly ready_targets: number
  readonly degraded_targets: number
  readonly conflicted_targets: number
}

type WorkspaceLiveSyncConflictSummary = {
  readonly conflict_id: string
  readonly link_id: string
  readonly source_agent_id: string
  readonly target_user_id: string
  readonly target_repo_root: string
  readonly path: string
  readonly next_action: string
}

type WorkspaceLiveSyncIgnoreStatus = {
  readonly ignore_file?: string | null
  readonly rules: readonly string[]
  readonly force_excludes: readonly string[]
}

type WorkspaceLiveSyncStatus = {
  readonly session_id: string
  readonly mode: WorkspaceLiveSyncMode
  readonly footer_state: WorkspaceLiveSyncFooterState
  readonly sync_groups: readonly WorkspaceLiveSyncGroupStatus[]
  readonly targets: readonly WorkspaceLiveSyncTargetStatus[]
  readonly conflicts: readonly WorkspaceLiveSyncConflictSummary[]
  readonly ignore: WorkspaceLiveSyncIgnoreStatus
}

type WorkspacePanelActionDialogState = {
  kind: WorkspacePanelActionDialogKind
  status: WorkspacePanelActionStatus
  message: string
  createMode: "auto" | "custom"
  branchDraft: string
  pathDraft: string
  baseRefDraft: string
  forceDelete: boolean
}

export type WorkspacePanelState = {
  sourceKey: string
  manualOverride: boolean
  directoryPath: string
  directoryDraft: string
  directoryEditing: boolean
  directorySuggestions: string[]
  directorySuggestionIndex: number
  directorySearchStatus: WorkspacePanelSearchStatus
  directorySearchMessage: string
  worktrees: WorkspaceWorktreeRecord[]
  selectedWorktreeId: string
  worktreeStatus: WorkspacePanelWorktreeStatus
  worktreeMessage: string
  activeTab: WorkspacePanelTab
  compareRef: string
  overviewStatus: WorkspaceGitOverviewStatus
  overviewMessage: string
  overview: WorkspaceGitOverview | null
  comparePickerOpen: boolean
  compareCustomRef: string
  worktreePickerOpen: boolean
  selectedWorktreePickerIndex: number
  repoFilesStatus: WorkspaceRepoFilesStatus
  repoFilesMessage: string
  repoFileListings: Record<string, WorkspaceRepoFileListing>
  repoFileExpandedPaths: string[]
  repoFileLoadingPaths: string[]
  fileViewerOpen: boolean
  fileViewerStatus: WorkspaceFileViewerStatus
  fileViewerMessage: string
  fileViewerPath: string
  fileViewerContent: WorkspaceFileContent | null
  commitMessage: string
  commitMessageEditedAt: number
  commitMenuOpen: boolean
  forcePushConfirm: boolean
  primaryGitAction: WorkspaceGitPrimaryAction
  gitActionStatus: WorkspaceGitActionStatus
  gitActionMessage: string
  commitMessageGenerationId: number
  actionDialog: WorkspacePanelActionDialogState | null
  liveSyncStatus: WorkspaceLiveSyncRefreshStatus
  liveSyncMessage: string
  liveSyncLinkDraft: string
  liveSyncDiagnosticView: WorkspaceLiveSyncDiagnosticView
  liveSync: WorkspaceLiveSyncStatus | null
}

export function createWorkspacePanelState(): WorkspacePanelState {
  return {
    sourceKey: "",
    manualOverride: false,
    directoryPath: "",
    directoryDraft: "",
    directoryEditing: false,
    directorySuggestions: [],
    directorySuggestionIndex: 0,
    directorySearchStatus: "idle",
    directorySearchMessage: "",
    worktrees: [],
    selectedWorktreeId: "",
    worktreeStatus: "idle",
    worktreeMessage: "",
    activeTab: "changes",
    compareRef: "origin/main",
    overviewStatus: "idle",
    overviewMessage: "",
    overview: null,
    comparePickerOpen: false,
    compareCustomRef: "",
    worktreePickerOpen: false,
    selectedWorktreePickerIndex: 0,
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
    commitMessageGenerationId: 0,
    actionDialog: null,
    liveSyncStatus: "idle",
    liveSyncMessage: "",
    liveSyncLinkDraft: "shared",
    liveSyncDiagnosticView: "status",
    liveSync: null,
  }
}
