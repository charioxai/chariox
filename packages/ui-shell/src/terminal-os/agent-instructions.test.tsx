// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type AgentRef, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { AgentInstructionsEditor, AgentInstructionsOption } from "./agent-instructions.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
const target = { kernelId: "k1", sessionId: "room", agentId: "a1" } as unknown as AgentRef
const byPlanner = { text: "Answer in French.\nBe brief.", changed_at_ms: Date.now(), changed_by: { kind: "agent", agent_id: "a2", name: "Planner" } }

async function open(t: TestContext, { stored = byPlanner as unknown, protocol = 1090, refuse = "", connected = true, loads = true } = {}) {
  const state = { stored, saved: [] as string[], closed: 0, edits: 0, refuse, connected, loads }
  const listeners = new Set<() => void>()
  const navigator = {
    kernels: {
      get: () => ({ order: ["k1"], byId: { k1: { connectivity: state.connected ? { state: "connected", protocol } : { state: "offline" } } } }),
      subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
    },
    requestKernel: async (_kernel: string, request: Record<string, unknown>) => {
      const update = request.UpdateAgentConfig as { instructions: string } | undefined
      if (!update && !state.loads) throw new Error("This agent was deleted.")
      if (!update) return { AgentSettings: { agent: { id: "a1", instructions: state.stored } } }
      if (state.refuse) throw new Error(state.refuse)
      state.saved.push(update.instructions)
      state.stored = { text: update.instructions, changed_at_ms: Date.now(), changed_by: { kind: "person" } }
      return { AgentConfigUpdated: {} }
    },
  } as unknown as Navigator
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const store = createDataStore({ principal: "person", persistence: null })
  await act(async () => root.render(<DataProvider store={store}>
    <AgentInstructionsOption navigator={navigator} target={target} onEdit={() => { state.edits++ }} onEnter={() => {}} />
    <AgentInstructionsEditor navigator={navigator} target={target} name="Writer" host={host} onClose={() => { state.closed++ }} />
  </DataProvider>))
  const field = () => host.querySelector("textarea")!
  return {
    state, host, field,
    retry: () => host.querySelector<HTMLButtonElement>("[data-agent-instructions-retry]"),
    connect: async () => { await act(async () => { state.connected = true; for (const listener of listeners) listener() }) },
    row: () => host.querySelector<HTMLElement>("[data-agent-instructions]"),
    note: () => host.querySelector("[role=status]")!.textContent!,
    save: () => host.querySelector<HTMLButtonElement>("button[type=submit]")!,
    type: async (text: string) => { await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(field(), text)
      field().dispatchEvent(new window.Event("input", { bubbles: true }))
    }) },
    submit: async () => { await act(async () => { host.querySelector("form")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) }) },
  }
}

test("row 1710: the person sees the agent's instructions and which agent changed them, and saves their own", async t => {
  const view = await open(t)
  assert.equal(view.row()!.querySelector("strong")!.textContent, "Answer in French.", "the row shows the first line")
  assert.equal(view.field().value, byPlanner.text)
  assert.match(view.note(), /^Changed by Planner · Today, \d\d:\d\d/)
  assert.equal(view.save().disabled, true, "nothing to save yet")
  await view.type("Answer in Finnish.")
  await view.submit()
  assert.deepEqual(view.state.saved, ["Answer in Finnish."])
  assert.equal(view.state.closed, 1)
  assert.match(view.note(), /^Changed by you · /)
  assert.equal(view.row()!.querySelector("strong")!.textContent, "Answer in Finnish.")
})

test("row 1710: a text over 8,192 bytes says by how much and is never cut or sent", async t => {
  const view = await open(t, { stored: null })
  assert.equal(view.row()!.querySelector("strong")!.textContent, "None")
  assert.match(view.note(), /^Not set yet\./)
  await view.type("ä".repeat(4_100))
  assert.match(view.note(), /shorten it by 8 bytes to save\.8,200 of 8,192 bytes$/)
  assert.equal(view.save().disabled, true)
  await view.submit()
  assert.deepEqual(view.state.saved, [])
  assert.equal(view.field().value.length, 4_100)
})

test("row 1710: a refused save keeps the text and says why", async t => {
  const view = await open(t, { refuse: "This agent was deleted." })
  await view.type("Be brief.")
  await view.submit()
  assert.match(view.note(), /This agent was deleted\./)
  assert.equal(view.field().value, "Be brief.")
  assert.equal(view.state.closed, 0)
  assert.equal(view.save().disabled, false, "the person can try again")
})

test("row 1710: an empty text removes the instructions, and an older machine shows no row", async t => {
  const view = await open(t)
  await view.type("")
  await view.submit()
  assert.deepEqual(view.state.saved, [""])
  assert.match(view.note(), /^Removed by you · /)
  assert.equal((await open(t, { protocol: 1060 })).row(), null)
})

test("row 1710: a load that fails says so and can be tried again", async t => {
  const view = await open(t, { loads: false })
  assert.match(view.note(), /^Not loaded: This agent was deleted\./)
  assert.equal(view.field().placeholder, "")
  assert.equal(view.row()!.querySelector("strong")!.textContent, "Not loaded")
  view.state.loads = true
  await act(async () => view.retry()!.click())
  assert.equal(view.field().value, byPlanner.text)
  assert.equal(view.field().readOnly, false)
  assert.equal(view.retry(), null)
})

test("row 1710: the text loads by itself when the machine connects", async t => {
  const view = await open(t, { connected: false })
  assert.match(view.note(), /^This machine is not connected/)
  assert.equal(view.retry(), null, "trying again would not help")
  await view.connect()
  assert.equal(view.field().value, byPlanner.text)
  assert.equal(view.row()!.querySelector("strong")!.textContent, "Answer in French.")
})
