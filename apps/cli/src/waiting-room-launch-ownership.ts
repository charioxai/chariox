import type { WaitingRoomState as RoomListState } from "./waiting-room-types.js"

export function createWaitingRoomLaunchOwnershipTracker(initialState: RoomListState) {
  let signature = launchIntentSignature(initialState)
  let revision = 0
  return {
    update(state: RoomListState): void {
      const nextSignature = launchIntentSignature(state)
      if (nextSignature !== signature) {
        signature = nextSignature
        revision += 1
      }
    },
    synchronize(state: RoomListState): void {
      signature = launchIntentSignature(state)
    },
    revision: () => revision,
  }
}

function launchIntentSignature(state: RoomListState): string {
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
