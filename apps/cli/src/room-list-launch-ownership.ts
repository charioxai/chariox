import type { RoomListState } from "./room-list-types.js"

export function createRoomListLaunchOwnershipTracker(initialState: RoomListState) {
  let signature = roomListLaunchIntentSignature(initialState)
  let revision = 0
  return {
    update(state: RoomListState): void {
      const nextSignature = roomListLaunchIntentSignature(state)
      if (nextSignature !== signature) {
        signature = nextSignature
        revision += 1
      }
    },
    synchronize(state: RoomListState): void {
      signature = roomListLaunchIntentSignature(state)
    },
    revision: () => revision,
  }
}

function roomListLaunchIntentSignature(state: RoomListState): string {
  return JSON.stringify([
    state.selectedMachineRef,
    state.providerId,
    state.accountProfileId,
    state.modelId,
    state.effort,
    state.executionMode,
    state.permissionLevel,
    state.workspaceLiveSyncMode,
    state.projectSelectionId ?? "default",
    state.worktreeSelectionId,
    state.sliceSelectionId,
    state.managedDevelopmentMode,
    state.managedRepositorySelection,
  ])
}
