import type { MachineAllocationCapability } from "./machine-allocation-api.js"
import type { RoomListRemoteState } from "./room-list-types.js"
export { NEW_MACHINE_ALLOCATION_REF } from "@chariox/kernel-client/room-list-runtime-placement"
import { NEW_MACHINE_ALLOCATION_REF } from "@chariox/kernel-client/room-list-runtime-placement"

export function roomListAllocationRemoteState(capability: MachineAllocationCapability | null | undefined): RoomListRemoteState {
  return { ...(capability !== undefined ? { machineAllocationCapability: capability } : {}), machineAllocationOffered: Boolean(capability?.offer && capability.actions.includes("acquire")) }
}
export function roomListConfiguresNewManagedMachine(machineRef: string | null | undefined): boolean { return machineRef === NEW_MACHINE_ALLOCATION_REF }
export const roomListUsesManagedMachine = roomListConfiguresNewManagedMachine
