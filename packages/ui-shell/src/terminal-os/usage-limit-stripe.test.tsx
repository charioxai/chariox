// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type AgentRef, type Navigator, type RoomSession, type RoomUsageLimit } from "@chariox/terminal-domain"
import { localTime } from "./local-time.js"
import { UsageLimitStripe } from "./usage-limit-stripe.js"

test("a usage stop with one button stays on one line; one that asks for a choice may wrap", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div id="app"></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  const navigator = { launch: createStore({ byKernel: {} }), warmLaunch: () => {} } as unknown as Navigator
  const agent = { kernelId: "k", sessionId: "r", agentId: "a" } as AgentRef
  const show = async (decision: RoomUsageLimit["decision"]) => {
    const limit: RoomUsageLimit = { provider: "claude", accountProfile: "work", accountLabel: "Work", resumesAtMs: null, decision }
    await act(async () => root.render(<UsageLimitStripe navigator={navigator} session={{} as RoomSession} agent={agent} model="claude-haiku-5-5" limit={limit} />))
    const stripe = dom.window.document.querySelector<HTMLElement>("[data-usage-limit-stripe]")!
    return { choice: stripe.dataset.workChoice, buttons: stripe.querySelectorAll("button").length, text: stripe.querySelector(".work-copy")!.textContent }
  }
  // The rules of data-work-choice put the buttons on a row of their own at phone width.
  assert.deepEqual(await show({ state: "armed", atMs: 0 }), { choice: undefined, buttons: 1, text: "Usage back: goes on soon" })
  const at = Date.now() + 3 * 86_400_000
  assert.equal((await show({ state: "armed", atMs: at })).text, `Resets ${localTime(at)}`)
  assert.equal((await show({ state: "declined" })).choice, undefined)
  const asking = await show({ state: "asking" })
  assert.equal(asking.choice, "true")
  assert.ok(asking.buttons > 1)
})
