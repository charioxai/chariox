// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"
import { pickDefaultStoreKernel, readSelectedMachine, resolveSelectedMachine, saveSelectedMachine, selectedMachineStoragePrefix } from "./selected-machine.js"

const id = (name: string) => name as KernelId
function memoryStorage(): ClientStorage {
  const values = new Map<string, string>()
  return { read: key => { const raw = values.get(key.name); return raw === undefined ? undefined : key.parse(raw) }, write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } } }
}
const kernel = (name: string, state: "connected" | "unreachable" = "connected") => ({ id: id(name), name, connectivity: { state } as never, availability: { shown: true, listed: true } as never })

test("the pick is kept per person and a stored blank means no pick", () => {
  const storage = memoryStorage()
  assert.equal(readSelectedMachine(storage, "ada"), null)
  saveSelectedMachine(storage, "ada", id("mac"))
  assert.equal(readSelectedMachine(storage, "ada"), "mac")
  assert.equal(readSelectedMachine(storage, "bob"), null)
  storage.write({ name: selectedMachineStoragePrefix + "eve", serialize: () => "{", parse: () => undefined }, null)
  assert.equal(readSelectedMachine(storage, "eve"), null)
})

test("the picked machine stays even when it stops answering; without it the first connected one is shown", () => {
  const machines = [kernel("mac", "unreachable"), kernel("phone"), kernel("b3")]
  assert.equal(resolveSelectedMachine(id("mac"), machines)?.id, "mac")
  assert.equal(resolveSelectedMachine(null, machines)?.id, "phone")
  assert.equal(resolveSelectedMachine(id("removed"), machines)?.id, "phone")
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

test("a picked machine that no list shows any more (given up as unreachable) is still the selected one; only a removed machine falls away", () => {
  const gone = { ...kernel("mac", "unreachable"), availability: { shown: false, listed: false } as never }
  const machines = [gone, kernel("phone")]
  assert.equal(resolveSelectedMachine(id("mac"), machines)?.id, "mac")
  assert.equal(resolveSelectedMachine(null, machines)?.id, "phone", "but it is never the default")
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
