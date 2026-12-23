// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelEventRecord, KernelId, KernelLink, KernelLinkStatus, KernelRequest } from "@chariox/terminal-domain"

import { localUiMachines } from "./local-ui-machines.js"

const own = "kernel-phone" as KernelId
const machine = (kernels: readonly string[], presence = "online") => ({ machine_id: "machine-studio", display_name: "Studio", presence, kernels: kernels.map(kernel_id => ({ kernel_id, local_protocol: 1051 })) })

const never = () => new Promise<void>(() => {})

function ownLink(answer: (request: KernelRequest) => unknown) {
  let status: KernelLinkStatus = { state: "connecting" }
  const statusListeners = new Set<(status: KernelLinkStatus) => void>(), eventListeners = new Set<(event: KernelEventRecord) => void>()
  const sent: KernelRequest[] = []
  const link = {
    kernelId: own, status: () => status,
    send: async (request: KernelRequest) => { sent.push(request); return answer(request) },
    onStatus: (listener: (status: KernelLinkStatus) => void) => { statusListeners.add(listener); return () => statusListeners.delete(listener) },
    onEvent: (listener: (event: KernelEventRecord) => void) => { eventListeners.add(listener); return () => eventListeners.delete(listener) },
    close: async () => {},
  } as unknown as KernelLink
  const settle = () => new Promise(resolve => setImmediate(resolve))
  return {
    link, sent, settle,
    ready: async () => { status = { state: "ready", protocol: 1051 }; for (const listener of statusListeners) listener(status); await settle() },
    event: (event: unknown) => { for (const listener of eventListeners) listener(event as KernelEventRecord) },
  }
}

test("the account's machines join this device once its own kernel lists them", async () => {
  const machines = localUiMachines(own, true, never)
  let changes = 0
  machines.directory.onChanged(() => { changes++ })
  const page = ownLink(() => ({ RemoteMachinesListed: { machines: [machine(["kernel-studio", own])], offline_machines: [] } }))
  assert.equal(machines.useOwnLink(page.link), page.link)
  assert.deepEqual((await machines.directory.list()).map(entry => entry.kernelId), [own], "this device is there before any answer")
  await page.ready()
  assert.deepEqual(page.sent, [{ ListRemoteMachines: null }])
  assert.deepEqual(await machines.directory.list(), [
    { kernelId: own, displayName: "This device", issuer: "kernel", presence: "online" },
    { kernelId: "kernel-studio", displayName: "Studio", machineId: "machine-studio", machineName: "Studio", issuer: "cloud", presence: "online" },
  ])
  assert.equal(changes, 1)
})

test("a machine that dropped stays listed as offline, and one that left the account goes", async () => {
  const machines = localUiMachines(own, true, never)
  const page = ownLink(() => ({ RemoteMachinesListed: { machines: [machine(["kernel-studio"])], offline_machines: [] } }))
  machines.useOwnLink(page.link)
  await page.ready()
  const others = async () => (await machines.directory.list()).slice(1).map(entry => `${entry.kernelId} ${entry.presence}`)
  page.event({ event: "remote_machines_changed", machines: [machine([], "reconnecting")], offline_machines: [] })
  assert.deepEqual(await others(), ["kernel-studio offline"])
  page.event({ event: "remote_machines_changed", machines: [], offline_machines: [{ machine_id: "machine-studio", display_name: "Studio", last_seen_ms: 1 }] })
  assert.deepEqual(await others(), ["kernel-studio offline"])
  page.event({ event: "remote_machines_changed", machines: [machine(["kernel-studio"])], offline_machines: [] })
  assert.deepEqual(await others(), ["kernel-studio online"])
  page.event({ event: "remote_machines_changed", machines: [], offline_machines: [] })
  assert.deepEqual(await others(), [])
})

test("machines the kernel learns only after its own connection is up appear without waiting for its next announcement", async () => {
  const waits: number[] = []
  let up = false
  const machines = localUiMachines(own, true, async ms => { waits.push(ms); up = waits.length === 2 })
  const page = ownLink(() => ({ RemoteMachinesListed: { machines: up ? [machine(["kernel-studio"])] : [], offline_machines: [] } }))
  machines.useOwnLink(page.link)
  await page.ready()
  await page.settle()
  assert.deepEqual((await machines.directory.list()).map(entry => entry.kernelId), [own, "kernel-studio"])
  assert.deepEqual(waits, [1000, 2000])
  assert.equal(page.sent.length, 3)
})

test("a device without an account shows itself alone", async () => {
  const machines = localUiMachines(own, true, never)
  const page = ownLink(() => { throw new Error("only this kernel's owner can list My kernels") })
  machines.useOwnLink(page.link)
  await page.ready()
  assert.deepEqual((await machines.directory.list()).map(entry => entry.kernelId), [own])
})

test("beside a private relay this device shows itself alone and asks for no other machine", async () => {
  const machines = localUiMachines(own, false)
  const page = ownLink(() => ({ RemoteMachinesListed: { machines: [machine(["kernel-studio"])], offline_machines: [] } }))
  machines.useOwnLink(page.link)
  await page.ready()
  page.event({ event: "remote_machines_changed", machines: [machine(["kernel-studio"])], offline_machines: [] })
  assert.deepEqual((await machines.directory.list()).map(entry => entry.kernelId), [own])
  assert.deepEqual(page.sent, [])
})

test("another machine's connection comes from this device's kernel, bound to the page's key", async () => {
  const machines = localUiMachines(own, true, never)
  const connection = { relay_url: "wss://relay.example/", relay_token: "token", token_expires_at: "2999-01-01T00:00:00.000Z", target_daemon_id: "kernel-studio" }
  const page = ownLink(request => "ResolveKernelClientConnection" in (request as object) ? { KernelClientConnectionResolved: { connection } } : null)
  await assert.rejects(machines.relayAccess.grant({ targetDaemonId: "kernel-studio", publicKeyThumbprint: "key" }), /not connected/)
  machines.useOwnLink(page.link)
  assert.deepEqual(await machines.relayAccess.grant({ targetDaemonId: "kernel-studio", publicKeyThumbprint: "key" }), {
    relayUrl: "wss://relay.example/", relayToken: "token", relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    target: { kernelRef: "kernel-studio", daemonId: "kernel-studio", status: "online" },
  })
  assert.deepEqual(page.sent, [{ ResolveKernelClientConnection: { kernel_ref: "kernel-studio", client_id: "local-ui:key", public_key_thumbprint: "key" } }])
  await assert.rejects(machines.relayAccess.grant({ targetDaemonId: "kernel-other", publicKeyThumbprint: "key" }), /another machine/)
  await page.link.close()
  await assert.rejects(machines.relayAccess.grant({ targetDaemonId: "kernel-studio", publicKeyThumbprint: "key" }), /not connected/)
})

test("row 1625: relay_status_changed updates this device's name live (with or without Cloud) and remote_machines_changed updates offline machine names", async () => {
  for (const cloud of [true, false]) {
    const machines = localUiMachines(own, cloud, never)
    let changes = 0
    machines.directory.onChanged(() => { changes++ })
    const page = ownLink(() => ({ RemoteMachinesListed: { machines: [machine(["kernel-studio"])], offline_machines: [] } }))
    machines.useOwnLink(page.link)
    await page.ready()
    const before = changes
    page.event({ event: "relay_status_changed", status: { machine_alias: "Desk Phone", os_machine_name: "mobian" } })
    assert.equal((await machines.directory.list())[0]?.displayName, "Desk Phone", `cloud=${cloud} updates own name on first rename`)
    assert.equal(changes, before + 1)
    page.event({ event: "relay_status_changed", status: { machine_alias: "Pocket Phone", os_machine_name: "mobian" } })
    assert.equal((await machines.directory.list())[0]?.displayName, "Pocket Phone", `cloud=${cloud} updates own name on second rename`)
    if (cloud) {
      page.event({ event: "remote_machines_changed", machines: [], offline_machines: [{ machine_id: "machine-studio", display_name: "Studio Renamed Offline", last_seen_ms: 2 }] })
      const studio = (await machines.directory.list()).find(entry => entry.kernelId === "kernel-studio")
      assert.equal(studio?.displayName, "Studio Renamed Offline")
      assert.equal(studio?.machineName, "Studio Renamed Offline")
    }
  }
})
