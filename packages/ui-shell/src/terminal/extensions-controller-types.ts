// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  AgentExtensionGrant,
  RemoteExtensionManifestSyncStatus,
} from "@chariox/kernel-transport/kernel-requests"
import type {
  WorkspaceFileViewerContextOpenInput,
} from "./workspace-file-viewer-controller.js"
import type { WorkspacePanelContext } from "./workspace-context-state.js"
import type {
  ExtensionsPanelState,
} from "./extensions-state.js"

export type ExtensionsKernelClient = {
  send<T>(request: unknown): Promise<T>
}

export type ExtensionsPanelAgent = {
  readonly id: string
  readonly agentRef?: string | null
  readonly remoteExecution?: Record<string, unknown> | null
  readonly extensionGrants?: readonly AgentExtensionGrant[]
  readonly mcpGrants: readonly string[]
  readonly remoteExtensionManifestSync?: RemoteExtensionManifestSyncStatus | null
}

export type ExtensionsPanelControllerDeps = {
  readonly getState: () => ExtensionsPanelState
  readonly setState: (state: ExtensionsPanelState) => void
  readonly currentContext: () => WorkspacePanelContext
  readonly agents: () => readonly ExtensionsPanelAgent[]
  readonly focusedAgentId: () => string | null
  readonly currentUserId?: () => string | null
  readonly sessionOwnerUserId?: () => string | null
  readonly sessionId: () => string | null
  readonly ensureClient: () => Promise<ExtensionsKernelClient>
  readonly render: () => void
  readonly reconcileAgentSnapshot: (snapshot: {
    readonly focused_agent_id: string | null
    readonly agents: readonly Record<string, unknown>[]
  }) => void
  readonly reconcileWorkflowAgentSnapshot?: (
    sessionId: string,
    snapshot: {
      readonly focused_agent_id: string | null
      readonly agents: readonly Record<string, unknown>[]
    },
  ) => void
  readonly openFileViewer: (input: WorkspaceFileViewerContextOpenInput) => void
}
