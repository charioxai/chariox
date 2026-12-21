import {
  externalProviderSessionAtSelection,
  externalProviderSessionPageSessions,
} from "@chariox/kernel-client/external-provider-sessions"
import {
  catalogModelOptions,
  providerCatalogIsLocalFallback,
  type CatalogModelOption,
  type ProviderCatalog,
} from "./provider-catalog.js"
import type { SessionListEntry } from "./sessions.js"
import {
  roomListRemoteKernels,
  roomListRemoteMachines,
} from "./room-list-remote-rows.js"
import { roomListLaunchPlacement } from "@chariox/kernel-client/room-list-runtime-placement"
import { roomListSessions } from "./room-list-session-rows.js"
import { waitingRoomAllSlices } from "./waiting-room-slice-rows.js"
import {
  selectedWaitingRoomSliceRef,
  selectedWaitingRoomSliceCreateMode,
  waitingRoomSelectedSlice,
  waitingRoomSlices,
} from "./waiting-room-slices.js"
import { roomListTerminals } from "./room-list-terminal-rows.js"
import type { RoomListRemoteState, RoomListState } from "./room-list-types.js"
import { normalizeRoomListProjectSelectionId, projectSelectionFromId } from "./room-list-projects.js"
import { roomListProjectsForNavigation } from "./room-list-project-rows.js"
import { selectedProviderAccount } from "./room-list-provider-accounts.js"

export function waitingRoomModel(state: RoomListState, catalog: ProviderCatalog) {
  return catalogModelOptions(catalog, state.providerId).find((option) => option.id === state.modelId) ?? null
}

export function waitingRoomEfforts(option: CatalogModelOption | null) {
  if (!option || option.variants.length === 0) {
    return [""]
  }
  return option.variants
}

export function waitingRoomChoice(
  state: RoomListState,
  sessions: SessionListEntry[],
  catalog: ProviderCatalog,
  remote: RoomListRemoteState = {},
) {
  const visibleSessions = roomListSessions(sessions)
  const model = waitingRoomModel(state, catalog)
  const remoteMachines = roomListRemoteMachines(remote)
  const remoteKernels = roomListRemoteKernels(remote)
  const terminals = roomListTerminals(remote)
  const externalProviderSessions = externalProviderSessionPageSessions(remote)
  const placement = roomListLaunchPlacement(state, remote)
  const slices = waitingRoomSlices(remote, {
    worktreeSelectionId: state.worktreeSelectionId,
    projectSelectionId: state.projectSelectionId,
    developmentMode: state.managedDevelopmentMode,
    repositorySelection: state.managedRepositorySelection,
    selectedMachineRef: placement.machineRef,
    selectedKernelRef: placement.kernelRef,
  })
  const allSlices = waitingRoomAllSlices(remote)
  const projects = roomListProjectsForNavigation(remote.projects, Boolean(state.showArchivedProjects))
  return {
    session: visibleSessions[state.sessionIndex] ?? null,
    project: projects[state.projectIndex ?? 0] ?? null,
    remoteMachine: remoteMachines[state.machineIndex] ?? null,
    remoteKernel: remoteKernels[state.remoteKernelIndex] ?? null,
    terminal: terminals[state.terminalIndex] ?? null,
    externalProviderSession: externalProviderSessionAtSelection(externalProviderSessions, {
      selectedExternalProviderSessionIndex: state.externalSessionIndex ?? 0,
    }),
    sliceInventory: allSlices[state.sliceIndex ?? 0] ?? null,
    slice: waitingRoomSelectedSlice(state.sliceSelectionId, slices),
    sliceRef: selectedWaitingRoomSliceRef(state.sliceSelectionId, slices),
    sliceCreate: selectedWaitingRoomSliceCreateMode(state.sliceSelectionId, state.sliceDisplayMode),
    machineRef: placement.machineRef,
    kernelRef: placement.kernelRef,
    workerKernelRef: placement.workerKernelRef,
    providerId: state.providerId,
    accountProfile: selectedProviderAccount(
      remote.providerAccounts,
      state.providerId,
      state.accountProfileId,
    ),
    model,
    effort: state.effort,
    projectSelection: projectSelectionFromId(normalizeRoomListProjectSelectionId(
      state.projectSelectionId,
      remote.projects,
      remote.workspaceId,
    ), state.projectNameDraft),
    providerCatalogFallback: providerCatalogIsLocalFallback(catalog),
  }
}
