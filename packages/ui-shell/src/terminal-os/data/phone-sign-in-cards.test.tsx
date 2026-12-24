// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1926: every machine tells of a device that was signed in with a phone. The person sees one card and settles it once.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, personInboxResource, type KernelId, type Navigator, type OutlineKernel, type PersonInbox } from "@chariox/terminal-domain"
import { DataProvider } from "./data-context.js"
import { inboxEntries, useInboxCardState } from "./use-person-inbox.js"

const cardId = "phone-sign-in:signed_in:4000:s1"
const kernel = (id: string, state = "connected") => ({ id, name: id, availability: { listed: true, machineUp: true }, connectivity: { state }, projects: [] }) as unknown as OutlineKernel
const inbox = (id: string): PersonInbox => {
  const notice = { card_type: "notify_person_notice_origin_agent", agent_id: id, agent_name: null, title: "Firefox on Windows was signed in with Sam's phone", body: null, link: null, priority: "high",
    origin: "kernel", created_at_ms: 4_000, read: false, folded: 0, action: { kind: "sign_out_device", label: "Sign out" } }
  const read = personInboxResource.sanitize({ cards: [{ card_id: id, session_id: "", snoozed_until_ms: null, body: { notice } }], mutes: [] })
  assert.ok(read)
  return read
}
const on = (...machines: readonly string[]) => new Map(machines.map(id => [id as KernelId, inbox(cardId)]))

test("one sign-in told on three machines is one card, answered on those that are there", () => {
  const entries = inboxEntries([kernel("laptop"), kernel("server"), kernel("old", "offline")], on("laptop", "server", "old"), 5_000)
  assert.equal(entries.length, 1)
  assert.deepEqual([entries[0]!.kernel.id, entries[0]!.alsoOn], ["laptop", ["server"]])
})

test("two sign-ins stay two cards", () => {
  const byKernel = new Map([["laptop" as KernelId, inbox(cardId)], ["server" as KernelId, inbox("phone-sign-in:signed_in:4000:s2")]])
  assert.equal(inboxEntries([kernel("laptop"), kernel("server")], byKernel, 5_000).length, 2)
})

test("Sign out is sent to every machine that shows the card, and the card stays until it is confirmed", async () => {
  const store = createDataStore({ principal: "person-1", persistence: null })
  const machines = ["laptop", "server"] as readonly string[] as readonly KernelId[]
  for (const id of machines) store.put(personInboxResource, id, undefined, inbox(cardId))
  const sent: [string, unknown][] = []
  let confirm = () => {}
  const confirmed = new Promise<void>(done => { confirm = done })
  const navigator = {
    requestKernel: async (id: KernelId, request: unknown) => { sent.push([id, request]); await confirmed; return { PersonInbox: { cards: [], mutes: [] } } },
  } as unknown as Navigator
  let change!: ReturnType<typeof useInboxCardState>["change"]
  const Holder = () => { change = useInboxCardState(navigator).change; return null }
  const root = createRoot(document.createElement("div"))
  await act(async () => { root.render(<DataProvider store={store}><Holder /></DataProvider>) })

  const [entry] = inboxEntries(machines.map(id => kernel(id)), on(...machines), 5_000)
  let result: Promise<boolean> | undefined
  await act(async () => { result = change.run([entry!], { signOut: true }) })
  const request = { SetInboxCardState: { card_ids: [cardId], change: { sign_out: {} } } }
  assert.deepEqual(sent, [["laptop", request], ["server", request]])
  const cards = () => machines.map(id => { const view = store.view(personInboxResource, id, undefined); return view.state === "data" ? view.data.cards.length : -1 })
  assert.deepEqual(cards(), [1, 1], "not confirmed yet")
  await act(async () => { confirm(); await result })
  assert.equal(await result, true)
  assert.deepEqual(cards(), [0, 0])
  await act(async () => { root.unmount() })
})

async function signOutWith(answers: Readonly<Record<string, "signed out" | "off">>) {
  const store = createDataStore({ principal: "person-1", persistence: null })
  const machines = Object.keys(answers) as readonly string[] as readonly KernelId[]
  for (const id of machines) store.put(personInboxResource, id, undefined, inbox(cardId))
  const navigator = {
    requestKernel: async (id: string) => {
      if (answers[id] === "off") throw new Error(`${id} cannot be reached.`)
      return { PersonInbox: { cards: [], mutes: [] } }
    },
  } as unknown as Navigator
  const told: string[] = []
  let change!: ReturnType<typeof useInboxCardState>["change"]
  const Holder = () => { change = useInboxCardState(navigator, message => { told.push(message) }).change; return null }
  const root = createRoot(document.createElement("div"))
  await act(async () => { root.render(<DataProvider store={store}><Holder /></DataProvider>) })
  const [entry] = inboxEntries(machines.map(id => kernel(id)), on(...machines), 5_000)
  let signedOut = false
  await act(async () => { signedOut = await change.run([entry!], { signOut: true }) })
  await act(async () => { root.unmount() })
  return { signedOut, told }
}

test("Sign out has worked when one machine confirms it, even if another cannot be reached", async () => {
  assert.deepEqual(await signOutWith({ laptop: "off", server: "signed out" }), { signedOut: true, told: [] })
})

test("Sign out that no machine could do is told once, with the reason", async () => {
  const { signedOut, told } = await signOutWith({ laptop: "off", server: "off" })
  assert.equal(signedOut, false)
  assert.equal(told.length, 1)
  assert.match(told[0]!, /Couldn’t sign the device out.*cannot be reached/)
})
