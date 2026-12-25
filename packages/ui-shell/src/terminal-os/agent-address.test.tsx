// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type AgentRef, type Navigator, type RoomBanner } from "@chariox/terminal-domain"
import { RoomWork } from "./room-work.js"

const queueChanges = createStore<readonly []>([])

test("row 2000: an agent's address is copied with one press, a new key is one press beside it, and the trigger says that the address is new", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div class="shell"><div id="app"></div></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const copied: string[] = [], sent: unknown[] = []
  Object.defineProperty(dom.window.navigator, "clipboard", { configurable: true, value: { writeText: async (value: string) => { copied.push(value) } } })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  const agent = { kernelId: "k", sessionId: "r", agentId: "a" } as AgentRef
  const navigator = {
    prompts: { queueChanges },
    requestKernel: async (_kernel: string, request: unknown) => { sent.push(request); return { AgentTriggerUpdated: {} } },
  } as unknown as Navigator
  const banner: RoomBanner = { id: "trigger:t", label: "HTTP", text: "POST /", triggerId: "t", triggerEnabled: true, address: "http://127.0.0.1:4100/first-key/" }
  const show = async (shown: RoomBanner, readOnly = false) => {
    await act(async () => root.render(<RoomWork navigator={navigator} agent={agent} name="Ada" banners={[shown]} readOnly={readOnly} />))
    return dom.window.document.querySelector('[data-banner-id="trigger:t"]')!
  }
  const press = (row: Element, action: string) => act(async () => row.querySelector<HTMLButtonElement>(`[data-action="${action}"]`)!.click())

  let row = await show(banner)
  assert.ok(!row.querySelector("[data-trigger-notice]"))
  assert.ok(!row.textContent!.includes("first-key"), "the address is a key and is not shown")
  await press(row, "copy-trigger-address")
  assert.deepEqual(copied, ["http://127.0.0.1:4100/first-key/"])
  await press(row, "new-trigger-key")
  assert.deepEqual(sent, [{ UpdateAgentTrigger: { session_id: "r", trigger_id: "t", new_key: true } }])

  const notice = "This address is new. Copy it again: programs that still use the old one are refused."
  row = await show({ ...banner, address: "http://127.0.0.1:4100/second-key/", notice })
  const line = row.querySelector("[data-trigger-notice]")!
  assert.equal(line.textContent, notice)
  assert.equal(line.parentElement, row, "the sentence has a line of its own, not the rest of the one-line text")
  await press(row, "copy-trigger-address")
  assert.equal(copied.at(-1), "http://127.0.0.1:4100/second-key/")

  row = await show(banner, true)
  assert.ok(!row.querySelector('[data-action="new-trigger-key"]'), "only who may change the trigger makes a new key")
})
