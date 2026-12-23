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
import { selectAgentPaneNotices } from "./data/person-notices.js"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { mount } from "./shell-test-support.js"
import { UsageLimitStripe } from "./usage-limit-stripe.js"

test("a usage stop with one button stays on one line; one that asks for a choice may wrap", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div id="app"></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  const navigator = { launch: createStore({ byKernel: {} }), warmLaunch: () => {} } as unknown as Navigator
  const agent = { kernelId: "k", sessionId: "r", agentId: "a" } as AgentRef
  const show = async (decision: RoomUsageLimit["decision"]) => {
    const limit: RoomUsageLimit = { promptId: "p1", provider: "claude", accountProfile: "work", accountLabel: "Work", resumesAtMs: null, decision }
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

test("the pane leaves out only the notice about the turn the usage limit stopped", () => {
  const notice = (cardId: string, createdAtMs: number) => ({ kernel: { id: "k" }, card: { kind: "notice", cardId, roomId: "r", notice: { agentId: "a", createdAtMs, priority: "high" } } }) as unknown as InboxEntry
  const stop = notice("turn_failed_p1", 20), other = notice("other", 10)
  const shown = (entries: readonly InboxEntry[], limitedPrompt?: string) => selectAgentPaneNotices(entries, "k", "r", "a", undefined, limitedPrompt).map(entry => entry.card.cardId)
  assert.deepEqual(shown([stop, other]), ["turn_failed_p1"])
  assert.deepEqual(shown([stop, other], "p1"), ["other"], "another notice of the same agent stays")
  assert.deepEqual(shown([stop], "p1"), [])
  assert.deepEqual(shown([stop], "p0"), ["turn_failed_p1"], "the notice of another turn stays")
})

test("the limit's line is the one place for its stop: no receipt and no notice of that turn beside it", async t => {
  const shell = await mount(t)
  shell.kernel.usageLimitStop = { prompt_id: "p1", provider: "codex", account_profile: "work", account_label: "Work", stopped_at_ms: 1, state: { state: "armed", at_ms: Date.now() + 86_400_000 } }
  const notice = (card_id: string, title: string, created_at_ms: number) => ({ card_id, session_id: "room-1", snoozed_until_ms: null, body: { notice: { card_type: "notify_person_notice_origin_agent", agent_id: "agent-1", agent_name: "reviewer", title, body: null, link: null, priority: "high", origin: "kernel", created_at_ms, read: false, folded: 0 } } })
  shell.kernel.notices = [notice("other", "Look at the report", 10), notice("turn_failed_p1", "reviewer stopped", 20)]
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  const stop = (prompt_id: string) => act(async () => {
    shell.kernel.emit({ event: "agent_work_updated", session_id: "room-1", work: { work_id: `task-${prompt_id}`, revision: 2, agent_id: "agent-1", prompt_id, state: "cancelled", reason: "You've hit your weekly limit" } })
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  const stack = () => shell.doc.querySelector("[data-agent-work-stack]")?.textContent ?? ""
  await stop("p1")
  assert.match(stack(), /Resets /)
  assert.doesNotMatch(stack(), /weekly limit/)
  assert.doesNotMatch(stack(), /reviewer stopped/)
  assert.match(stack(), /Look at the report/)
  await stop("p2")
  assert.match(stack(), /weekly limit/, "the receipt of another turn stays")
})
