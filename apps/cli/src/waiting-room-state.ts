import {
  externalProviderSessionPageHasMore,
  externalProviderSessionPageSessions,
  externalProviderSessionSelectionIndex,
} from "@chariox/kernel-client/external-provider-sessions"
import {
  defaultBackendProviderId,
  hasProviderRegistry,
  normalizeBackendProviderId,
  selectConfiguredModel,
  selectConfiguredVariant,
  type BackendProviderId,
  type ProviderCatalog,
} from "./provider-catalog.js"
import type { SessionListEntry } from "./sessions.js"
import {
  DEFAULT_THEME_REGISTRY,
  normalizeThemeName,
  type ThemeRegistry,
} from "./theme-registry.js"
import { waitingRoomEfforts } from "./waiting-room-choice.js"
import {
  roomListRemoteKernels,
  roomListRemoteMachines,
} from "./room-list-remote-rows.js"
import { normalizeRoomListLaunchPlacement } from "@chariox/kernel-client/room-list-runtime-placement"
import {
  roomListPreviewSessions,
  roomListSessions,
} from "./room-list-session-rows.js"
import {
  normalizeWaitingRoomSliceSelection,
  waitingRoomSlices,
} from "./waiting-room-slices.js"
import { waitingRoomAllSlices } from "./waiting-room-slice-rows.js"
import { roomListTerminals } from "./room-list-terminal-rows.js"
import { normalizeWaitingRoomWorktreeSelectionId } from "./waiting-room-worktrees.js"
import type { RoomListRemoteState, RoomListState } from "./room-list-types.js"
import {
  normalizeRoomListProjectSelectionId,
} from "./room-list-projects.js"
import { roomListProjectsForNavigation } from "./room-list-project-rows.js"
import { roomListConfiguresNewManagedMachine } from "./room-list-machine-allocation.js"
import { normalizeRoomListManagedDraft, roomListProjectRepositoryOptions } from "./room-list-context-selection.js"
import { normalizeProviderAccountProfileId } from "./room-list-provider-accounts.js"

export function createWaitingRoomState(
  sessions: SessionListEntry[],
  catalog: ProviderCatalog,
  providerId: BackendProviderId,
  model: string,
  effort: string,
  themeId: unknown = "opencode",
  themeRegistry: ThemeRegistry = DEFAULT_THEME_REGISTRY,
): RoomListState {
  const resolvedProviderId = providerId
    ? normalizeBackendProvider(providerId)
    : defaultBackendProviderId()
  const registryPending = !hasProviderRegistry()
  const selected = selectConfiguredModel(catalog, model, resolvedProviderId)
  const configuredModelPending = (catalog.source === "local_fallback" || registryPending)
    && Boolean(model && model !== "default")
    && selected?.id !== model && !selected?.id.endsWith(`/${model}`)
  const configuredEffortPending = (catalog.source === "local_fallback" || registryPending)
    && Boolean(effort.trim())
    && !selected
  return normalizeWaitingRoomState(
    {
      focus: "new",
      sessionIndex: 0,
      externalSessionIndex: 0,
      machineIndex: 0,
      remoteKernelIndex: 0,
      sliceIndex: 0,
      terminalIndex: 0,
      worktreeSelectionId: normalizeWaitingRoomWorktreeSelectionId(),
      workspaceLiveSyncMode: "off",
      selectedMachineRef: "local",
      selectedKernelRef: "local",
      managedDevelopmentMode: "empty",
      managedRepositoryIndex: 0,
      sliceSelectionId: "none",
      sliceDisplayMode: "headless",
      providerId: resolvedProviderId,
      accountProfileId: "default",
      modelId: configuredModelPending ? model : selected?.id ?? model,
      effort: configuredModelPending || configuredEffortPending ? effort : selectConfiguredVariant(selected, effort),
      executionMode: "build",
      permissionLevel: "yolo",
      themeId: normalizeThemeName(themeId, themeRegistry),
      introStep: 0,
      keyState: { up: false, down: false, left: false, right: false },
    },
    sessions,
    catalog,
    themeRegistry,
  )
}

export function normalizeWaitingRoomState(
  state: RoomListState,
  sessions: SessionListEntry[],
  catalog: ProviderCatalog,
  themeRegistry: ThemeRegistry = DEFAULT_THEME_REGISTRY,
  remote: RoomListRemoteState = {},
): RoomListState {
  const visibleSessions = roomListSessions(sessions)
  const previewSessions = roomListPreviewSessions(sessions)
  const remoteMachines = roomListRemoteMachines(remote)
  const remoteKernels = roomListRemoteKernels(remote)
  const allSlices = waitingRoomAllSlices(remote)
  const terminals = roomListTerminals(remote)
  const projects = roomListProjectsForNavigation(remote.projects, Boolean(state.showArchivedProjects))
  const externalSessions = externalProviderSessionPageSessions(remote)
  const placement = normalizeRoomListLaunchPlacement(state, remote)
  const slices = waitingRoomSlices(remote, {
    worktreeSelectionId: state.worktreeSelectionId,
    projectSelectionId: state.projectSelectionId,
    developmentMode: state.managedDevelopmentMode,
    repositorySelection: state.managedRepositorySelection,
    selectedMachineRef: placement.selectedMachineRef,
    selectedKernelRef: placement.selectedKernelRef,
  })
  const providerId = state.providerId
    ? normalizeBackendProvider(state.providerId)
    : defaultBackendProviderId()
  const accountProfileId = normalizeProviderAccountProfileId(remote.providerAccounts, providerId, state.accountProfileId)
  const registryPending = !hasProviderRegistry()
  const selected = selectConfiguredModel(catalog, state.modelId, providerId)
  const configuredModelPending = (catalog.source === "local_fallback" || registryPending)
    && Boolean(state.modelId && state.modelId !== "default")
    && selected?.id !== state.modelId && !selected?.id.endsWith(`/${state.modelId}`)
  const configuredEffortPending = (catalog.source === "local_fallback" || registryPending)
    && Boolean(state.effort.trim())
    && !selected
  const efforts = waitingRoomEfforts(selected)
  const sliceSelection = normalizeWaitingRoomSliceSelection(
    state.sliceSelectionId,
    state.sliceDisplayMode,
    slices,
  )
  const configuresManaged = roomListConfiguresNewManagedMachine(placement.selectedMachineRef)
  const configuresSliceDevelopment = !configuresManaged
    && Boolean(sliceSelection.sliceSelectionId && sliceSelection.sliceSelectionId !== "none")
  const sliceDevelopmentFocus = state.focus === "managed-development"
    || state.focus === "managed-repositories"
  const focus = (state.focus.startsWith("managed-")
    && !configuresManaged
    && !(configuresSliceDevelopment && sliceDevelopmentFocus))
    ? sliceDevelopmentFocus ? "slice" : "launch-machine"
    : (visibleSessions.length === 0 && (state.focus === "session" || state.focus === "join-sessions"))
    ? "new"
    : previewSessions.length === 0 && state.focus === "session"
      ? "join-sessions"
    : externalSessions.length === 0 && state.focus === "external-session"
      ? visibleSessions.length > 0 ? "join-sessions" : "new"
    : state.focus === "external-session-more" && !externalProviderSessionPageHasMore(remote)
      ? externalSessions.length > 0 ? "external-session" : visibleSessions.length > 0 ? "join-sessions" : "new"
    : remoteMachines.length === 0 && state.focus === "machine"
      ? "relay"
        : remoteKernels.length === 0 && state.focus === "remote-kernel"
          ? "relay"
        : allSlices.length === 0 && state.focus === "slice-entry"
          ? "slice"
        : terminals.length === 0 && state.focus === "terminal"
          ? "add-terminal"
        : projects.length === 0 && state.focus === "project-entry"
          ? "new"
        : state.focus === "slice-display"
          ? "slice"
          : state.focus
  const normalized = normalizeRoomListManagedDraft({
    ...state,
    focus,
    providerId,
    accountProfileId,
    sessionIndex: visibleSessions.length === 0 ? 0 : modulo(state.sessionIndex, visibleSessions.length),
    projectIndex: projects.length === 0 ? 0 : modulo(state.projectIndex ?? 0, projects.length),
    showArchivedProjects: Boolean(state.showArchivedProjects),
    externalSessionIndex: externalProviderSessionSelectionIndex(externalSessions, {
      selectedExternalProviderSessionIndex: state.externalSessionIndex ?? null,
    }),
    machineIndex: remoteMachines.length === 0 ? 0 : modulo(state.machineIndex, remoteMachines.length),
    remoteKernelIndex: remoteKernels.length === 0 ? 0 : modulo(state.remoteKernelIndex, remoteKernels.length),
    sliceIndex: allSlices.length === 0 ? 0 : modulo(state.sliceIndex ?? 0, allSlices.length),
    terminalIndex: terminals.length === 0 ? 0 : modulo(state.terminalIndex, terminals.length),
    worktreeSelectionId: normalizeWaitingRoomWorktreeSelectionId(state.worktreeSelectionId),
    workspaceLiveSyncMode: normalizeWorkspaceLiveSyncMode(state.workspaceLiveSyncMode),
    selectedMachineRef: placement.selectedMachineRef,
    selectedKernelRef: placement.selectedKernelRef,
    ...((state.projectSelectionId !== undefined || remote.projects !== undefined)
      ? {
          projectSelectionId: normalizeRoomListProjectSelectionId(
            state.projectSelectionId,
            remote.projects,
            remote.workspaceId,
          ),
        }
      : {}),
    ...(sliceSelection.sliceSelectionId !== undefined ? { sliceSelectionId: sliceSelection.sliceSelectionId } : {}),
    ...(sliceSelection.sliceDisplayMode !== undefined ? { sliceDisplayMode: sliceSelection.sliceDisplayMode } : {}),
    modelId: configuredModelPending ? state.modelId : selected?.id ?? state.modelId,
    effort: configuredModelPending || configuredEffortPending || efforts.includes(state.effort) ? state.effort : efforts[0] ?? "",
    executionMode: waitingRoomExecutionMode(state),
    permissionLevel: waitingRoomPermissionLevel(state),
    themeId: normalizeThemeName(state.themeId, themeRegistry),
  }, remote)
  const selectedRepositoryTargetExists = normalized.managedDevelopmentMode === "current_project"
    && roomListProjectRepositoryOptions(normalized, remote).length > 1
  if (normalized.focus === "managed-repositories" && !selectedRepositoryTargetExists) {
    return { ...normalized, focus: "managed-development" }
  }
  return normalized
}

export function waitingRoomExecutionMode(
  state: Pick<RoomListState, "executionMode">,
): "build" | "plan" {
  return state.executionMode === "plan" ? "plan" : "build"
}

export function waitingRoomPermissionLevel(
  state: Pick<RoomListState, "permissionLevel">,
): "required" | "yolo" {
  return state.permissionLevel === "required" ? "required" : "yolo"
}

function normalizeWorkspaceLiveSyncMode(value: RoomListState["workspaceLiveSyncMode"]): RoomListState["workspaceLiveSyncMode"] {
  return value === "managed" || value === "tracked" ? value : "off"
}

function normalizeBackendProvider(value: string): BackendProviderId {
  return normalizeBackendProviderId(value)
}

function modulo(value: number, size: number) {
  if (size <= 0) {
    return 0
  }
  return ((value % size) + size) % size
}
