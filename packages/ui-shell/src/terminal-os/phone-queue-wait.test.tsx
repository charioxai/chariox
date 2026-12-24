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

const agent = { kernelId: "k", sessionId: "r", agentId: "a" } as AgentRef
const navigator = { prompts: { queueChanges: createStore<readonly []>([]) } } as unknown as Navigator
const waiting: RoomBanner = { id: "queue:q1", label: "Queued", text: "Run the tests again", queuedPromptId: "q1", launchWait: "Waiting for builder" }
const plain: RoomBanner = { id: "queue:q2", label: "Queued", text: "Then push", queuedPromptId: "q2" }

async function rowsAt(t: test.TestContext, phone: boolean): Promise<(id: string) => HTMLElement> {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div id="app"></div></main>')
  dom.window.matchMedia = ((query: string) => ({ matches: phone && query.includes("max-width"), media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  await act(async () => root.render(<RoomWork navigator={navigator} agent={agent} name="builder" banners={[waiting, plain]} />))
  return id => dom.window.document.querySelector<HTMLElement>(`[data-banner-id="${id}"]`)!
}

test("Row 1894 a phone row says on a second line what a queued prompt waits for", async t => {
  const row = await rowsAt(t, true)
  assert.equal(row("queue:q1").lastElementChild?.className, "work-wait")
  assert.equal(row("queue:q1").querySelector(".work-wait")?.textContent, "Waiting for builder")
  assert.equal(row("queue:q2").querySelector(".work-wait"), null)
})

test("Row 1894 a wide row says it once, beside the text", async t => {
  const row = await rowsAt(t, false)
  assert.equal(row("queue:q1").querySelector(".work-wait"), null)
  assert.equal(row("queue:q1").textContent?.match(/Waiting for builder/g)?.length, 1)
})
