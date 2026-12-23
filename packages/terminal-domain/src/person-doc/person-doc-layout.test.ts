// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { createDataStore } from "../data/store.js"
import { flushPromises, manualTime } from "../data/test-support.js"
import type { KernelId } from "../platform/kernel-link.js"
import { memoryPersonAssetStore } from "../platform/person-asset-store.js"
import { memoryPersonDocPersistence } from "../platform/person-doc-persistence.js"
import { editPauseMs, type PersonDocKernels } from "./person-doc-carrier.js"
import { startPersonDocClient } from "./person-doc-client.js"
import { newPersonDocCopy, readPersonDocCopy, resolvedPersonDoc, writePersonDoc, type PersonDocCopy } from "./person-doc-copy.js"
import { personLayoutWrites, type PersonLayoutChange } from "./person-doc-layout.js"
import { defaultDockPosition } from "./person-dock-position.js"
import { FakePersonDocKernel, fakePersonDocKernels } from "./fake-person-doc-kernel.testing.js"
import { personDocResource } from "./person-doc-resource.js"

const id = (value: string) => value as KernelId
const defaults = ["desktop", "apps", "room", "files", "vault", "terminal"]
let replicas = 0
const nextReplica = () => (0xd0 + ++replicas).toString(16).padStart(16, "0")

function device(time: ReturnType<typeof manualTime>, kernels: PersonDocKernels) {
  const data = createDataStore({ principal: "person-1", persistence: null })
  const persistence = memoryPersonDocPersistence()
  const client = startPersonDocClient({ data, resource: personDocResource, persistence, assets: memoryPersonAssetStore(), objectUrls: { create: () => "blob:none", revoke: () => {} }, kernels, replica: nextReplica, now: time.now, schedule: time.schedule, report: () => {} })
  const section = (kind: "desktop" | "phone" = "desktop") => { const view = data.view(personDocResource, null, undefined); return view.state === "data" ? view.data.layout[kind] : null }
  /** The dock as the shell shows it: the section's apps (the default dock while it has none) in key order, a default app at its default key. */
  const view = (kind: "desktop" | "phone" = "desktop") => {
    const held = section(kind)?.dock.apps ?? {}
    const ids = Object.keys(held).length === 0 ? defaults : Object.keys(held)
    const positions = Object.fromEntries(ids.flatMap(app => { const position = held[app]?.position ?? defaultDockPosition(defaults, app); return position === undefined ? [] : [[app, position]] }))
    return { kept: [...ids].sort((a, b) => `${positions[a] ?? "~"} ${a}` < `${positions[b] ?? "~"} ${b}` ? -1 : 1), positions }
  }
  const dock = (kind: "desktop" | "phone" = "desktop") => view(kind).kept
  /** The person drags `app` to `index` of the dock as this client shows it. */
  const move = (app: string, index: number): PersonLayoutChange => ({ kind: "dock-keep", device: "desktop", app, index, shown: view().kept, positions: view().positions })
  return { client, data, persistence, section, dock, move }
}

async function settle(time: ReturnType<typeof manualTime>) {
  await flushPromises()
  time.advance(editPauseMs)
  await flushPromises()
}


test("B2 a dock order change on one client reaches a second client through the kernel, as positions in the desktop section", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3"))
  const first = device(time, fakePersonDocKernels([b3]).port), second = device(time, fakePersonDocKernels([b3]).port)
  await flushPromises()
  // Vault moves to the front of the default dock: the first change writes the default dock out, in its new order.
  await first.client.layout(first.move("vault", 2))
  assert.deepEqual(first.dock(), ["desktop", "apps", "vault", "room", "files", "terminal"], "shown at once on this client")
  await settle(time)
  assert.deepEqual(second.dock(), ["desktop", "apps", "vault", "room", "files", "terminal"], "and on the second client")
  assert.ok(b3.held.every(({ entry }) => entry.path.startsWith("layout.desktop.dock.apps.") && entry.by === "you"))
  assert.deepEqual(second.section("phone")?.dock.apps, {}, "the phone section is untouched")
})

test("B2 two clients moving different dock apps at once keep both moves, even as their first dock change: each move writes only its own app's position", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3"))
  const kernels = [fakePersonDocKernels([b3]), fakePersonDocKernels([b3])]
  const [left, right] = kernels.map(({ port }) => device(time, port)) as [ReturnType<typeof device>, ReturnType<typeof device>]
  await flushPromises()
  // Both offline, both on the default dock: left moves Files to the front, right moves Terminal behind Room.
  kernels.forEach(({ set }) => set(id("b3"), "down"))
  await left.client.layout(left.move("files", 0))
  await right.client.layout(right.move("terminal", 3))
  assert.deepEqual(left.dock(), ["files", "desktop", "apps", "room", "vault", "terminal"])
  assert.deepEqual(right.dock(), ["desktop", "apps", "room", "terminal", "files", "vault"])
  kernels.forEach(({ set }) => set(id("b3"), 1024))
  await settle(time)
  await settle(time)
  for (const client of [left, right]) assert.deepEqual(client.dock(), ["files", "desktop", "apps", "room", "terminal", "vault"], "both moves survive on both clients")
  const byCopy = new Map<string, number>()
  for (const { entry } of b3.held) byCopy.set(entry.stamp.r, (byCopy.get(entry.stamp.r) ?? 0) + 1)
  assert.deepEqual([...byCopy.values()], [7, 7], "each copy: the default dock's apps (no key) and one position")
  // Moved again later, on a dock both share: still one write.
  await left.client.layout(left.move("vault", 0))
  await settle(time)
  assert.deepEqual(b3.held.slice(14).map(({ entry }) => entry.path), ["layout.desktop.dock.apps.vault.position"])
  assert.deepEqual(right.dock(), ["vault", "files", "desktop", "apps", "room", "terminal"])
})

test("B2 keeping and removing a dock app are add-wins set writes; a removed app is gone on every client", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3"))
  const first = device(time, fakePersonDocKernels([b3]).port), second = device(time, fakePersonDocKernels([b3]).port)
  await flushPromises()
  await first.client.layout({ kind: "dock-remove", device: "desktop", app: "vault", shown: defaults })
  assert.deepEqual(first.dock(), ["desktop", "apps", "room", "files", "terminal"], "the default dock is written out without it")
  await first.client.layout(first.move("machines", 1))
  await first.client.layout({ kind: "dock-remove", device: "desktop", app: "room", shown: first.dock() })
  await settle(time)
  assert.deepEqual(second.dock(), ["desktop", "machines", "apps", "files", "terminal"])
  const removes = b3.held.map(({ entry }) => entry).filter(entry => entry.op === "remove")
  assert.deepEqual(removes.map(entry => entry.path), ["layout.desktop.dock.apps.vault", "layout.desktop.dock.apps.room"], "the default dock written out, then each app removed")
  const remove = removes[1]
  assert.ok(remove?.op === "remove" && remove.seen.length === 1, "its tombstone names the add it saw")
})

test("B2 neighbours left with equal keys by two concurrent moves: the next move writes the shown order out again", () => {
  const copy = newPersonDocCopy("person-1", "00000000000000c1")
  // Room goes between Files and Vault, which both sit at "V".
  const writes = personLayoutWrites(resolvedPersonDoc(writePersonDoc(copy, [{ op: "add", path: "layout.desktop.dock.apps.room" }], 1)), { kind: "dock-keep", device: "desktop", app: "room", index: 1, shown: ["room", "files", "vault"], positions: { room: "1", files: "V", vault: "V" } })
  const positions = writes.flatMap(write => "value" in write ? [[write.path.split(".")[4], write.value]] : [])
  assert.deepEqual(positions.map(([app]) => app), ["files", "room", "vault"])
  assert.ok(positions.every(([, position], index) => index === 0 || String(positions[index - 1]![1]) < String(position)), "strictly ascending keys")
})

test("B2 a layout field marked this device only stays on this client: never sent, painted over its section, cleared by Reset look", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3"))
  const first = device(time, fakePersonDocKernels([b3]).port), second = device(time, fakePersonDocKernels([b3]).port)
  await flushPromises()
  await second.client.layout({ kind: "field", device: "desktop", field: "panelWidth", value: "compact" })
  await settle(time)
  await first.client.deviceOnly("layout.desktop.panelWidth", true)
  await first.client.layout({ kind: "field", device: "desktop", field: "panelWidth", value: "expanded" })
  await first.client.layout({ kind: "field", device: "desktop", field: "panelPinned", value: false })
  assert.equal(first.section()?.panelWidth, "expanded", "this client shows its own width")
  await settle(time)
  assert.equal(second.section()?.panelWidth, "compact", "the other client keeps the shared width")
  assert.equal(second.section()?.panelPinned, false, "an unmarked field still travels")
  assert.ok(!b3.requests.flatMap(request => request.entries).some(entry => entry.path === "layout.desktop.panelWidth" && entry.op === "set" && entry.value === "expanded"), "the device-only width never left this client")
  await second.client.layout({ kind: "field", device: "desktop", field: "panelWidth", value: "compact" })
  await settle(time)
  assert.equal(first.section()?.panelWidth, "expanded", "a shared change does not paint over the device-only value")
  const stored = await first.persistence.read("person-1")
  assert.deepEqual(stored?.deviceOnly, { "layout.desktop.panelWidth": "expanded" }, "kept beside the copy")
  assert.deepEqual(readPersonDocCopy(JSON.parse(JSON.stringify(stored))), stored, "and read back from the store")
  await first.client.resetLook(() => [{ path: "appearance.active", value: "original" }])
  assert.equal(first.section()?.panelWidth, "compact", "Reset look clears the layer: the shared width shows again")
  assert.deepEqual((await first.persistence.read("person-1"))?.deviceOnly, {})
})

test("B2 phone dock marked this device only keeps local dock order on this phone while another phone keeps the shared order", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3"))
  const phoneA = device(time, fakePersonDocKernels([b3]).port)
  const phoneB = device(time, fakePersonDocKernels([b3]).port)
  await flushPromises()
  const movePhone = (client: ReturnType<typeof device>, app: string, index: number): PersonLayoutChange => ({
    kind: "dock-keep", device: "phone", app, index, shown: client.dock("phone"),
    positions: Object.fromEntries(client.dock("phone").map(id => [id, client.section("phone")?.dock.apps[id]?.position ?? defaultDockPosition(defaults, id)!])),
  })
  await phoneB.client.layout(movePhone(phoneB, "vault", 1))
  await settle(time)
  assert.deepEqual(phoneA.dock("phone"), ["desktop", "vault", "apps", "room", "files", "terminal"], "shared phone dock reached phone A")
  await phoneA.client.deviceOnly("layout.phone.dock", true)
  await phoneA.client.layout(movePhone(phoneA, "terminal", 0))
  assert.deepEqual(phoneA.dock("phone"), ["terminal", "desktop", "vault", "apps", "room", "files"], "phone A shows its device-only dock order")
  await settle(time)
  assert.deepEqual(phoneB.dock("phone"), ["desktop", "vault", "apps", "room", "files", "terminal"], "phone B keeps the shared phone order")
  assert.ok(!b3.held.some(({ entry }) => entry.path === "layout.phone.dock.apps.terminal.position"), "the local dock move never reached the kernel")
  const stored = await phoneA.persistence.read("person-1")
  assert.deepEqual(readPersonDocCopy(JSON.parse(JSON.stringify(stored))), stored, "the device-only dock persists and validates on reload")
  await phoneA.client.resetLook(() => [{ path: "appearance.active", value: "original" }])
  assert.deepEqual(phoneA.dock("phone"), ["desktop", "vault", "apps", "room", "files", "terminal"], "Reset look clears the local dock layer")
})

test("B2 only a layout field or dock can be kept on this device, and a stored copy without its device-only layer reads as absent", async () => {
  const time = manualTime()
  const client = device(time, fakePersonDocKernels([]).port)
  await flushPromises()
  for (const path of ["layout.desktop.dock.apps.room.position", "appearance.active", "layout.tablet.panelWidth"]) {
    await assert.rejects(client.client.deviceOnly(path, true), /Only a layout field/, path)
  }
  const { deviceOnly: _layer, ...older } = newPersonDocCopy("person-1", "00000000000000c2")
  assert.equal(readPersonDocCopy(older as Omit<PersonDocCopy, "deviceOnly">), undefined)
})
