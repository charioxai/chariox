// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"
import { assistantListsSettled, machineAnswered, machineProvedUnusable, pickDefaultStoreKernel, readSelectedMachine, resolveSelectedMachine, saveSelectedMachine, selectedMachineStoragePrefix } from "./selected-machine.js"

const id = (name: string) => name as KernelId
function memoryStorage(): ClientStorage {
  const values = new Map<string, string>()
  return { read: key => { const raw = values.get(key.name); return raw === undefined ? undefined : key.parse(raw) }, write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } } }
}
const kernel = (name: string, state: "connected" | "reconnecting" | "connecting" | "unreachable" = "connected") => ({ id: id(name), name, connectivity: { state } as never, availability: { shown: true, listed: true } as never })

test("the pick is kept per person and a stored blank means no pick", () => {
  const storage = memoryStorage()
  assert.equal(readSelectedMachine(storage, "ada"), null)
  saveSelectedMachine(storage, "ada", id("mac"))
  assert.equal(readSelectedMachine(storage, "ada"), "mac")
  assert.equal(readSelectedMachine(storage, "bob"), null)
  storage.write({ name: selectedMachineStoragePrefix + "eve", serialize: () => "{", parse: () => undefined }, null)
  assert.equal(readSelectedMachine(storage, "eve"), null)
})

test("the picked machine stays even when it stops answering; without it the default assistant's machine or first by name is shown (no connect race)", () => {
  const machines = [kernel("mac", "unreachable"), kernel("phone"), kernel("b3")]
  assert.equal(resolveSelectedMachine(id("mac"), machines)?.id, "mac")
  assert.equal(resolveSelectedMachine(null, machines)?.id, "b3", "first listed by name wins regardless of connect order")
  assert.equal(resolveSelectedMachine(null, machines, null, null, true, id("phone"))?.id, "phone", "default assistant's machine wins over alphabetical order")
  assert.equal(resolveSelectedMachine(null, machines, null, null, true, null, false), null, "waits before stamping a fallback when default is not settled yet")
  assert.equal(resolveSelectedMachine(null, machines, null, null, true, id("phone"), false), null, "also with a default known: another machine may still bring a newer one")
  assert.equal(resolveSelectedMachine(id("removed"), machines)?.id, "b3")
  assert.equal(resolveSelectedMachine(null, [kernel("mac", "unreachable")])?.id, "mac")
  assert.equal(resolveSelectedMachine(null, []), null)
})

test("without a pick the machine this client runs on is the default, even when another one answers first; a pick wins over it", () => {
  const machines = [kernel("mac"), kernel("phone"), kernel("b3", "unreachable")]
  assert.equal(resolveSelectedMachine(null, machines, id("b3"))?.id, "b3")
  assert.equal(resolveSelectedMachine(id("phone"), machines, id("b3"))?.id, "phone")
  assert.equal(resolveSelectedMachine(null, machines, id("gone"))?.id, "mac", "an own machine the person does not have is no default")
  assert.equal(resolveSelectedMachine(id("gone"), machines, id("phone"))?.id, "phone", "a removed pick falls to the own machine")
})

test("a picked or remembered machine that no list shows any more (offline/unreachable) is still the selected one; only a removed machine falls away once directory is ready", () => {
  const gone = { ...kernel("mac", "unreachable"), availability: { shown: false, listed: false } as never }
  const machines = [gone, kernel("phone")]
  assert.equal(resolveSelectedMachine(id("mac"), machines)?.id, "mac")
  assert.equal(resolveSelectedMachine(null, machines, null, id("mac"))?.id, "mac", "remembered unreachable/offline machine stays selected")
  assert.equal(resolveSelectedMachine(null, [kernel("phone")], null, id("mac"), false), null, "waits while directory is still loading")
  assert.equal(resolveSelectedMachine(null, [kernel("phone")], null, id("mac"), true)?.id, "phone", "falls away once full directory confirms removal")
  assert.equal(resolveSelectedMachine(null, machines)?.id, "phone", "but an unlisted machine is never chosen as the default when a listed one exists")
  assert.equal(resolveSelectedMachine(id("removed"), machines)?.id, "phone")
})

test("row 1469: pickDefaultStoreKernel skips unreachable and unusable own machines for a connected Store-enabled machine", () => {
  const lima = kernel("lima-phoneusb", "unreachable")
  const k9afb = kernel("9afb", "connected")
  const studio = kernel("studio", "connected")
  const store = { order: [lima.id, k9afb.id, studio.id], byId: { [lima.id]: lima, [k9afb.id]: k9afb, [studio.id]: studio } } as never
  assert.equal(pickDefaultStoreKernel([lima, k9afb, studio], store, null, lima.id, new Set()), k9afb.id)
  assert.equal(pickDefaultStoreKernel([lima, k9afb, studio], store, k9afb.id, lima.id, new Set([k9afb.id])), studio.id)
  assert.equal(pickDefaultStoreKernel([lima, k9afb, studio], store, studio.id, lima.id, new Set([k9afb.id])), studio.id)
})

test("3107: a machine nobody can choose is never picked by itself, whether it is first by name, own or the default assistant's", () => {
  const studio = kernel("studio")
  for (const state of ["needs-update", "access-expired"] as const) {
    const attic = { ...kernel("attic"), connectivity: { state } as never, availability: { shown: state === "needs-update", listed: false } as never }
    assert.equal(resolveSelectedMachine(null, [attic, studio]), studio)
    assert.equal(resolveSelectedMachine(null, [attic, studio], attic.id), studio)
    assert.equal(resolveSelectedMachine(null, [attic, studio], null, null, true, attic.id), studio)
    assert.equal(resolveSelectedMachine(null, [attic]), null)
    // The person's saved choice stays theirs: it is shown with its own line and nothing else is taken.
    assert.equal(resolveSelectedMachine(null, [attic, studio], null, attic.id), attic)
  }
})

test("3107: \"no default assistant\" is an answer only once every machine has said which assistants it has, or is not going to say it now", () => {
  const machine = (state: string, { listed = true, rooms = "loading" }: { readonly listed?: boolean; readonly rooms?: string } = {}) => ({ id: id("mac"), connectivity: { state } as never, availability: { shown: true, listed } as never, roomList: { state: rooms } as never })
  assert.equal(assistantListsSettled([], {}), false, "no machine is no answer")
  assert.equal(assistantListsSettled([machine("connected", { rooms: "ready" })], {}), false, "its assistants are not there yet")
  assert.equal(assistantListsSettled([machine("connected", { rooms: "ready" })], { mac: [] }), true)
  assert.equal(assistantListsSettled([machine("connected")], { mac: [] }), false, "its Rooms are still loading")
  for (const state of ["offline", "unreachable", "needs-update", "access-expired"]) assert.equal(assistantListsSettled([machine(state)], {}), true, state)
  for (const state of ["connecting", "unknown"]) assert.equal(assistantListsSettled([machine(state, { listed: false })], {}), false, state)
  assert.equal(assistantListsSettled([machine("reconnecting", { listed: false })], {}), true, "a machine nobody can choose keeps nobody waiting")
  assert.equal(assistantListsSettled([machine("offline"), machine("connecting")], {}), false, "one is still on its way")
})

test("3107: only a machine that proved unusable is given up, not one that stopped answering", () => {
  const at = (state: string) => ({ connectivity: { state } as never })
  assert.deepEqual(["needs-update", "access-expired", "unreachable", "offline", "connecting", "connected"].filter(state => machineProvedUnusable(at(state))), ["needs-update", "access-expired"])
  assert.equal(machineProvedUnusable(undefined), false)
  assert.deepEqual([machineAnswered(at("connected")), machineAnswered(at("connecting"))], [true, false])
})
