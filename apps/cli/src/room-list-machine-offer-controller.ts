import { roomListConfiguresNewManagedMachine } from "./room-list-machine-allocation.js"
import type { RoomListRemoteState, RoomListState } from "./room-list-types.js"
export type RoomListMachineOfferKeyEvent = { name: string; eventType?: string }
export function createRoomListMachineOfferController(deps: {
  isOpen(): boolean
  state(): RoomListState
  remote(): RoomListRemoteState
  openOverlay(): void
  closeOverlay(): void
}) {
  return {
    open(): boolean {
      if (!roomListConfiguresNewManagedMachine(deps.state().selectedMachineRef) || !deps.remote().machineAllocationCapability?.offer) return false
      deps.openOverlay()
      return true
    },
    handleKey(event: RoomListMachineOfferKeyEvent): boolean {
      if (!deps.isOpen()) return false
      if (event.eventType !== "release" && ["return", "enter"].includes(event.name)) deps.closeOverlay()
      return true
    },
  }
}
