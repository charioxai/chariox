// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  getRoomEnvironmentResourceInventoryRequest,
  getRoomEnvironmentSliceRequest,
  parseRoomEnvironmentResourceInventoryResponse,
  parseRoomEnvironmentSliceResponse,
  roomEnvironmentResourceInventoryMinimumProtocolVersion,
  type RoomEnvironmentIdentity,
  type RoomEnvironmentSnapshot,
} from "@chariox/kernel-transport/room-environment-requests"

type KernelClient = { send<T>(request: unknown): Promise<T> }

export class RoomEnvironmentIdentityStore {
  private readonly records = new Map<string, RoomEnvironmentIdentity>()
  private readonly generations = new Map<string, number>()

  stateFor(environment: RoomEnvironmentSnapshot | null, connected: boolean): RoomEnvironmentIdentity | null {
    if (!connected || !environment) return null
    const identity = this.records.get(environment.session_id)
    return identity?.environmentId === environment.environment_id
      && identity.runtimeGeneration === environment.runtime_generation
      ? identity
      : null
  }

  async refresh(
    client: KernelClient,
    environment: RoomEnvironmentSnapshot,
    protocolVersion: number | null | undefined,
    options: { readonly force?: boolean } = {},
  ): Promise<void> {
    const sessionId = environment.session_id
    if (typeof protocolVersion !== "number" || protocolVersion < roomEnvironmentResourceInventoryMinimumProtocolVersion) {
      this.generations.set(sessionId, (this.generations.get(sessionId) ?? 0) + 1)
      this.records.delete(sessionId)
      return
    }
    if (!options.force && this.stateFor(environment, true)) return
    const generation = (this.generations.get(sessionId) ?? 0) + 1
    this.generations.set(sessionId, generation)
    // Routine polling must not interrupt input while the same identity is revalidated.
    if (!this.stateFor(environment, true)) this.records.delete(sessionId)
    try {
      const bindingResponse = await client.send<unknown>(getRoomEnvironmentSliceRequest(sessionId, protocolVersion))
      if (this.generations.get(sessionId) !== generation) return
      const sliceId = parseRoomEnvironmentSliceResponse(bindingResponse, sessionId)
      if (!sliceId) {
        this.records.delete(sessionId)
        return
      }
      if (this.records.get(sessionId)?.sliceId !== sliceId) this.records.delete(sessionId)
      const inventoryResponse = await client.send<unknown>(
        getRoomEnvironmentResourceInventoryRequest(sessionId, sliceId, protocolVersion),
      )
      const identity = parseRoomEnvironmentResourceInventoryResponse(
        inventoryResponse,
        sessionId,
        environment.environment_id,
        environment.runtime_generation,
        sliceId,
      )
      if (this.generations.get(sessionId) === generation) this.records.set(sessionId, identity)
    } catch {
      // The Room panel remains usable; an observer must fail closed without a verified identity.
      if (this.generations.get(sessionId) === generation) this.records.delete(sessionId)
    }
  }
}
