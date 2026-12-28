// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, KernelsState, OutlineKernel } from "@chariox/terminal-domain"
import {
  aggregateMachineStatus,
  kernelIsConnected,
  kernelStatusSource,
  kernelSupportsJobPlacement,
  nodeIsConnected,
  nodeNeedsUpdate,
  outlineKernelIsConnected,
  outlineKernelStatus,
} from "./machine-tree-connectivity.js"
import { jobDestinations, machineTree, TreeOrder, type MachineNode } from "../machines/process-tree.js"

const k1 = "k1" as KernelId
const k2 = "k2" as KernelId

function makeKernels(): KernelsState {
  return {
    order: [k1, k2],
    byId: {
      [k1]: {
        id: k1,
        name: "alpha",
        machineId: "m1",
        machinePresence: "online",
        connectivity: { state: "connected", protocol: 1100 },
      },
      [k2]: {
        id: k2,
        name: "beta",
        machineId: "m2",
        machinePresence: "online",
        connectivity: { state: "needs-update", protocol: 500 },
      },
    },
  } as unknown as KernelsState
}

test("row 2046: machine-tree-connectivity helpers evaluate connection, protocol, and aggregate status", () => {
  const kernels = makeKernels()
  assert.equal(kernelIsConnected(kernels, k1), true)
  assert.equal(kernelIsConnected(kernels, k2), false)
  assert.equal(kernelIsConnected(kernels, undefined), false)

  assert.equal(kernelSupportsJobPlacement(kernels, k1, 1013), true)
  assert.equal(kernelSupportsJobPlacement(kernels, k1, 1200), false)
  assert.equal(kernelSupportsJobPlacement(kernels, k2, 100), false)

  const outlineK1 = { connectivity: { state: "connected", protocol: 1100 } } as unknown as OutlineKernel
  const outlineK2 = { connectivity: { state: "needs-update", protocol: 500 } } as unknown as OutlineKernel
  assert.equal(outlineKernelIsConnected(outlineK1), true)
  assert.equal(outlineKernelIsConnected(outlineK2), false)

  const node1 = { status: outlineKernelStatus(outlineK1) }
  const node2 = { status: outlineKernelStatus(outlineK2) }
  assert.equal(nodeIsConnected(node1), true)
  assert.equal(nodeNeedsUpdate(node1), false)
  assert.equal(nodeIsConnected(node2), false)
  assert.equal(nodeNeedsUpdate(node2), true)
  assert.deepEqual(kernelStatusSource(node2), { connectivity: { state: "needs-update", protocol: 500 } })
  assert.deepEqual(kernelStatusSource({}), {})

  const agg = aggregateMachineStatus([node2, node1])
  assert.equal(agg.status?.state, "connected")
  assert.equal(agg.state, "Connected")
  assert.deepEqual(aggregateMachineStatus([]), { state: "—" })
})

test("row 2046: machineTree and jobDestinations derive machine status and destinations through data/machine-tree-connectivity", () => {
  const kernels = {
    order: [k1, k2],
    byId: {
      [k1]: { id: k1, name: "alpha", machineId: "m1", machinePresence: "online", connectivity: { state: "connected", protocol: 1100 } },
      [k2]: { id: k2, name: "beta", machineId: "m2", machinePresence: "online", connectivity: { state: "connected", protocol: 1100 } },
    },
  } as unknown as KernelsState
  const outline = [
    { id: k1, name: "alpha", machineName: "AlphaBox", connectivity: { state: "connected", protocol: 1100 }, connectivityLabel: "Connected", projects: [] },
    { id: k2, name: "beta", machineName: "BetaBox", connectivity: { state: "connected", protocol: 1100 }, connectivityLabel: "Connected", projects: [] },
  ] as unknown as OutlineKernel[]
  const nodes = machineTree(outline, kernels, {}, new Map([[k1, 1000], [k2, 1000]]), {}, new TreeOrder())
  assert.equal(nodes.length, 2)
  assert.equal(nodes[0]!.status?.state, "connected")
  assert.equal(nodes[0]!.state, "Connected")

  const heldJob: MachineNode = {
    id: "job-node",
    kind: "process",
    label: "cargo build",
    state: "Waiting — memory limit",
    rows: [],
    children: [],
    target: { kernel: k1, room: "r1", owner: { kind: "agent", id: "a1" } },
    process: {
      process_id: "job-123",
      pid: 0,
      command: "cargo build",
      age_ms: 1000,
      sampled_at_ms: 1000,
      owner: { kind: "agent", id: "a1" },
      state: { kind: "held", reason: "memory", command_line: "cargo build" },
    } as unknown as NonNullable<MachineNode["process"]>,
  }
  const destinations = jobDestinations(heldJob, nodes, kernels)
  assert.equal(destinations.length, 1)
  assert.equal(destinations[0]!.kernel, k2)
  assert.equal(destinations[0]!.label, "BetaBox")
})
