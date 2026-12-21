// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  getWorkspaceFileContentRequest,
} from "@chariox/kernel-transport/kernel-requests"
import type { WorkspaceReadClient } from "./workspace-read-client.js"
import {
  beginWorkspaceFileViewerRefreshState,
  closeWorkspaceFileViewerState,
  openWorkspaceFileViewerState,
  workspaceFileViewerContentState,
  workspaceFileViewerNotModifiedState,
  workspaceFileViewerRefreshFailedState,
  workspaceFileViewerRefreshRequest,
  workspaceFileViewerRequestStillCurrent,
  type WorkspaceFileViewerRefreshRequest,
} from "./workspace-file-viewer-state.js"
import type {
  WorkspaceFileContent,
  WorkspacePanelState,
} from "./workspace-state.js"
import {
  workspacePanelExistingWorktreeOptionId,
  workspacePanelSelectedWorktreePath,
} from "./workspace-worktree-projection.js"

type WorkspaceFileViewerKernelClient = {
  send<T>(request: unknown): Promise<T>
}

export type WorkspaceFileViewerContextOpenInput = {
  readonly sourceKey: string
  readonly directoryPath: string
  readonly worktreeId: string
  readonly path: string
  readonly canRefresh: boolean
  readonly loadingMessage: string
  readonly unavailableMessage: string
  readonly virtualContent?: WorkspaceFileContent
}

type WorkspaceFileViewerControllerDeps = {
  readonly getState: () => WorkspacePanelState
  readonly setState: (state: WorkspacePanelState) => void
  readonly ensureClient: () => Promise<WorkspaceFileViewerKernelClient>
  readonly workspaceRead?: (path: string) => WorkspaceReadClient
  readonly contextIdentity?: () => string
  readonly render: () => void
  readonly warn?: (message: string, error: unknown) => void
}

export class WorkspaceFileViewerController {
  private refreshSequence = 0
  private refreshInFlight = false
  private refreshPending = false
  private pendingIdentity: string | undefined
  private inFlightIdentity: string | undefined
  private inFlightSequence = 0
  private activeRead: WorkspaceReadClient | undefined

  constructor(private readonly deps: WorkspaceFileViewerControllerDeps) {}

  open(path: string): void {
    const nextState = openWorkspaceFileViewerState(this.deps.getState(), path)
    if (!nextState) {
      return
    }
    this.invalidate()
    this.deps.setState(nextState)
    this.deps.render()
    void this.refresh({ force: true })
  }

  openContextPath(input: WorkspaceFileViewerContextOpenInput): void {
    this.invalidate()
    const virtualContent = input.virtualContent ?? null
    this.deps.setState({
      ...this.deps.getState(),
      sourceKey: input.sourceKey,
      directoryPath: input.directoryPath,
      directoryDraft: input.directoryPath,
      selectedWorktreeId: workspacePanelExistingWorktreeOptionId(input.worktreeId || input.directoryPath),
      fileViewerOpen: true,
      fileViewerPath: input.path,
      fileViewerContent: virtualContent,
      fileViewerStatus: virtualContent ? "ready" : input.canRefresh ? "loading" : "error",
      fileViewerMessage: virtualContent ? "" : input.canRefresh ? input.loadingMessage : input.unavailableMessage,
    })
    this.deps.render()
    if (input.canRefresh) {
      void this.refresh({ force: true })
    }
  }

  close(): void {
    this.invalidate()
    this.deps.setState(closeWorkspaceFileViewerState(this.deps.getState()))
    this.deps.render()
  }

  invalidate(): void {
    this.refreshSequence += 1
    this.refreshPending = false
  }

  async refresh(options: { force?: boolean } = {}): Promise<void> {
    if (this.refreshInFlight && this.inFlightIdentity === this.deps.contextIdentity?.()
      && (!this.activeRead || this.activeRead.isCurrent())) {
      if (options.force) {
        this.refreshPending = true
        this.pendingIdentity = this.deps.contextIdentity?.()
      }
      return
    }
    this.refreshPending = false
    const state = this.deps.getState()
    const request = workspaceFileViewerRefreshRequest(state, {
      worktreeId: workspacePanelSelectedWorktreePath(state),
      force: options.force,
    })
    if (!request) {
      return
    }
    const sequence = ++this.refreshSequence
    const identity = this.deps.contextIdentity?.()
    const read = this.deps.workspaceRead?.(request.workspaceId)
    this.activeRead = read
    this.inFlightIdentity = identity
    this.inFlightSequence = sequence
    this.refreshInFlight = true
    const loadingState = beginWorkspaceFileViewerRefreshState(state)
    if (loadingState !== state) {
      this.deps.setState(loadingState)
      this.deps.render()
    }
    try {
      const client = read ?? await this.deps.ensureClient()
      if (!this.requestIsCurrent(sequence, identity, request) || read && !read.isCurrent()) return
      const response = await client.send<Record<string, unknown>>(getWorkspaceFileContentRequest(
        request.workspaceId,
        request.worktreeId,
        request.path,
        request.compareRef,
        request.knownFingerprint,
        750_000,
      ))
      const currentState = this.deps.getState()
      if (!this.requestIsCurrent(sequence, identity, request) || read && !read.isCurrent()) return
      const notModified = workspaceFileContentNotModifiedFromResponse(response)
      if (notModified?.fingerprint && notModified.path === request.path) {
        const nextState = workspaceFileViewerNotModifiedState(currentState)
        this.deps.setState(nextState)
        if (nextState.fileViewerStatus !== currentState.fileViewerStatus
          || nextState.fileViewerMessage !== currentState.fileViewerMessage) {
          this.deps.render()
        }
        return
      }
      const content = workspaceFileContentFromResponse(response)
      if (!content) {
        throw new Error("machine did not return file content")
      }
      const latestState = this.deps.getState()
      if (!workspaceFileViewerRequestStillCurrent(
        latestState,
        request,
        workspacePanelSelectedWorktreePath(latestState),
      )) {
        return
      }
      const result = workspaceFileViewerContentState(latestState, content)
      this.deps.setState(result.state)
      if (result.unchanged
        && result.state.fileViewerStatus === latestState.fileViewerStatus
        && result.state.fileViewerMessage === latestState.fileViewerMessage) {
        return
      }
      this.deps.render()
    } catch (error) {
      const currentState = this.deps.getState()
      if (!this.requestIsCurrent(sequence, identity, request) || read && !read.isCurrent()) return
      this.warn("workspace file viewer refresh failed", error)
      this.deps.setState(workspaceFileViewerRefreshFailedState(
        currentState,
        error instanceof Error ? error.message : "file unavailable",
      ))
      this.deps.render()
    } finally {
      if (this.inFlightSequence === sequence) {
        this.refreshInFlight = false
        this.activeRead = undefined
        if (sequence === this.refreshSequence && read && !read.isCurrent()) {
          this.deps.setState({ ...this.deps.getState(), fileViewerStatus: "idle", fileViewerMessage: "" })
          this.deps.render()
        }
        if (this.refreshPending) {
          this.refreshPending = false
          if (this.deps.getState().fileViewerOpen) {
            if (this.pendingIdentity === this.deps.contextIdentity?.()) void this.refresh({ force: true })
            else this.connectionChanged()
          }
        }
      }
    }
  }

  private requestIsCurrent(sequence: number, identity: string | undefined, request: WorkspaceFileViewerRefreshRequest): boolean {
    const state = this.deps.getState()
    if (sequence !== this.refreshSequence || !workspaceFileViewerRequestStillCurrent(
      state, request, workspacePanelSelectedWorktreePath(state),
    )) return false
    if (identity !== this.deps.contextIdentity?.()) {
      this.connectionChanged()
      return false
    }
    return true
  }

  private connectionChanged(): void {
    this.invalidate()
    this.deps.setState({
      ...this.deps.getState(),
      fileViewerStatus: "error",
      fileViewerPath: "",
      fileViewerContent: null,
      fileViewerMessage: "Machine connection changed. Reopen the file from its current workspace.",
    })
    this.deps.render()
  }

  private warn(message: string, error: unknown): void {
    this.deps.warn?.(message, error)
  }
}

type WorkspaceFileContentNotModified = {
  readonly workspace_id?: string
  readonly worktree_id?: string
  readonly path?: string
  readonly fingerprint?: string
}

export function workspaceFileContentNotModifiedFromResponse(
  response: Record<string, unknown>,
): WorkspaceFileContentNotModified | null {
  const payload = recordField(response, "WorkspaceFileContentNotModified")
  return Object.keys(payload).length > 0
    ? payload as WorkspaceFileContentNotModified
    : null
}

export function workspaceFileContentFromResponse(response: Record<string, unknown>): WorkspaceFileContent | null {
  const content = recordField(response, "WorkspaceFileContent").content
  return content && typeof content === "object" && !Array.isArray(content)
    ? content as WorkspaceFileContent
    : null
}

function recordField(value: Record<string, unknown>, field: string): Record<string, unknown> {
  const nested = value[field]
  return nested && typeof nested === "object" && !Array.isArray(nested)
    ? nested as Record<string, unknown>
    : {}
}
