import {
  controlPlaneRequest,
  type ControlPlaneRequest,
  type ControlPlaneResponse,
} from "@chariox/kernel-client/ipc-control-plane-requests"
import type { LocalIpcClient } from "./ipc.js"
import { expectVariant } from "./ipc-response.js"

export type MachineAllocationCapability = NonNullable<Extract<ControlPlaneResponse, { kind: "capabilities" }>["machine_allocation"]>
export type MachineAllocation = Extract<ControlPlaneResponse, { kind: "machine" }>

export async function machineAllocationRequest(
  client: LocalIpcClient,
  request: ControlPlaneRequest,
): Promise<ControlPlaneResponse> {
  const response = await client.send<Record<string, unknown>>(controlPlaneRequest(request))
  const envelope = expectVariant<Record<string, unknown>>(response, "ControlPlane")
  const result = Object.hasOwn(envelope, "result") ? envelope.result : undefined
  if (!result || typeof result !== "object" || Array.isArray(result) || !Object.hasOwn(result, "kind") || typeof (result as { kind?: unknown }).kind !== "string") {
    throw new Error("The kernel returned an unexpected connected-service response.")
  }
  return result as ControlPlaneResponse
}

export async function machineAllocationCapability(client: LocalIpcClient): Promise<MachineAllocationCapability | null> {
  const result = await machineAllocationRequest(client, { action: "capabilities" })
  if (result.kind !== "capabilities") throw new Error("The kernel returned a different connected-service operation.")
  return result.machine_allocation
}

export async function acquireMachineAllocation(
  client: LocalIpcClient,
  capabilityRevision: string,
  requestId: string,
): Promise<MachineAllocation> {
  if (!capabilityRevision.trim() || !requestId.trim()) {
    throw new Error("Machine acquisition requires a non-empty capability revision and request ID.")
  }
  const result = await machineAllocationRequest(client, {
    action: "acquire", capability_revision: capabilityRevision, request_id: requestId,
  })
  if (result.kind !== "machine") throw new Error("The kernel returned a different connected-service operation.")
  return result
}

export async function getMachineAllocation(client: LocalIpcClient, allocationRef: string): Promise<MachineAllocation> {
  if (!allocationRef.trim()) {
    throw new Error("Machine allocation lookup requires a non-empty allocation reference.")
  }
  const result = await machineAllocationRequest(client, { action: "get", allocation_ref: allocationRef })
  if (result.kind !== "machine" || result.allocation_ref !== allocationRef) {
    throw new Error("The kernel returned a different machine allocation.")
  }
  return result
}
