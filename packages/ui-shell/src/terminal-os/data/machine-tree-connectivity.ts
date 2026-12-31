// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { connectivityLabel, kernelConnectivity, type KernelConnectivity, type KernelId, type KernelsState, type OutlineKernel } from "@chariox/terminal-domain"

export type MachineNodeStatus = KernelConnectivity

/** Whether `kernelId` is currently connected in `kernels`. */
export function kernelIsConnected(kernels: KernelsState, kernelId: KernelId | undefined): boolean {
  return kernelId !== undefined && kernels.byId[kernelId]?.connectivity.state === "connected"
}

/** Whether `origin` is connected at or above `minProtocol` for enrolled job placement. */
export function kernelSupportsJobPlacement(kernels: KernelsState, origin: KernelId, minProtocol: number): boolean {
  const status = kernels.byId[origin]?.connectivity
  return status?.state === "connected" && (status.protocol ?? 0) >= minProtocol
}

/** Whether an outline kernel is currently connected. */
export function outlineKernelIsConnected(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected"
}

/** Whether an outline kernel is currently connecting or in an initial unknown state. */
export function outlineKernelIsConnecting(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connecting" || kernel.connectivity.state === "unknown"
}

/** Reported protocol version of a connected outline kernel, or null when offline/unknown. */
export function outlineKernelProtocol(kernel: OutlineKernel): number | null {
  return kernel.connectivity.state === "connected" ? kernel.connectivity.protocol : null
}

/** Extracts a machine node's status snapshot from an outline kernel. */
export function outlineKernelStatus(kernel: OutlineKernel): MachineNodeStatus {
  return kernel.connectivity
}

/** Whether a machine/kernel tree node is connected. */
export function nodeIsConnected(node: { readonly status?: MachineNodeStatus }): boolean {
  return node.status?.state === "connected"
}

/** Whether a machine/kernel tree node requires a Chariox update. */
export function nodeNeedsUpdate(node: { readonly status?: MachineNodeStatus }): boolean {
  return node.status?.state === "needs-update"
}

/** Adapts a machine/kernel tree node's status for `<KernelStatusLine>`. */
export function kernelStatusSource(node: { readonly status?: MachineNodeStatus }): { readonly connectivity?: MachineNodeStatus } {
  return node.status ? { connectivity: node.status } : {}
}

/** A machine is as reachable as its most reachable kernel. */
export function aggregateMachineStatus(children: readonly { readonly status?: MachineNodeStatus }[]): {
  readonly status?: MachineNodeStatus
  readonly state: string
} {
  const status = (["connected", "reconnecting", "connecting"] as const)
    .map(state => children.find(row => row.status?.state === state)?.status)
    .find(found => found !== undefined) ?? children[0]?.status
  return {
    ...(status ? { status } : {}),
    state: status ? connectivityLabel(status) : "—",
  }
}
