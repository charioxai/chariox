// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type AgentRef, type Navigator, type RoomSession, type RoomUsageLimit } from "@chariox/terminal-domain"
import { bannerEntries } from "./app-requests.js"
import { localTime } from "./local-time.js"
import { selectAgentPaneNotices } from "./data/person-notices.js"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { mount } from "./shell-test-support.js"
import { terminalOsStyles } from "./styles.js"
import { UsageLimitStripe } from "./usage-limit-stripe.js"
import { paneStyles } from "./pane-styles.js"

test("a usage stop with one button stays on one line; one that asks for a choice may wrap", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div id="app"></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  const navigator = { launch: createStore({ byKernel: {} }), warmLaunch: () => {} } as unknown as Navigator
  const agent = { kernelId: "k", sessionId: "r", agentId: "a" } as AgentRef
  const show = async (decision: RoomUsageLimit["decision"], resumesAtMs: number | null = null) => {
    const limit: RoomUsageLimit = { promptId: "p1", provider: "claude", accountProfile: "work", accountLabel: "Work", resumesAtMs, decision }
    await act(async () => root.render(<UsageLimitStripe navigator={navigator} session={{} as RoomSession} agent={agent} model="claude-haiku-5-5" limit={limit} />))
    const stripe = dom.window.document.querySelector<HTMLElement>("[data-usage-limit-stripe]")!
    return { choice: stripe.dataset.workChoice, buttons: stripe.querySelectorAll("button").length, text: stripe.querySelector(".work-copy")!.textContent }
  }
  // The rules of data-work-choice put the buttons on a row of their own at phone width.
  assert.deepEqual(await show({ state: "armed", atMs: 0 }), { choice: undefined, buttons: 1, text: "Trying again soon" })
  const at = Date.now() + 3 * 86_400_000
  assert.equal((await show({ state: "armed", atMs: at }, at)).text, `Resets ${localTime(at)}`)
  assert.equal((await show({ state: "armed", atMs: at })).text, `Next try at ${localTime(at)}`)
  assert.equal((await show({ state: "declined" })).choice, undefined)
  const asking = await show({ state: "asking" })
  assert.equal(asking.choice, "true")
  assert.ok(asking.buttons > 1)

  // At phone width (<= 440px container), armed and declined usage-limit stripes must wrap their reset time and stack their button so the full reset time is readable without tapping.
  const narrowBlock = terminalOsStyles.match(/@container\s*\(max-width:\s*440px\)\s*\{([\s\S]*?)\n\}/)?.[1] ?? ""
  assert.match(narrowBlock, /\[data-usage-limit-stripe\]/, "narrow container stacks [data-usage-limit-stripe] actions onto a second row")
  assert.match(narrowBlock, /\[data-usage-limit-stripe\]\s+\.work-copy[\s\S]*white-space:\s*normal/, "narrow container wraps [data-usage-limit-stripe] .work-copy so reset time is never cut")
})

test("the agent pane leaves out turn_failed_* notices while keeping other notices, Notification Center, and pop-ups", () => {
  const notice = (cardId: string, createdAtMs: number) => ({ kernel: { id: "k" }, card: { kind: "notice", cardId, roomId: "r", notice: { agentId: "a", createdAtMs, priority: "high" } } }) as unknown as InboxEntry
  const stop = notice("turn_failed_p1", 20), otherStop = notice("turn_failed_p2", 30), other = notice("other", 10)
  const shown = (entries: readonly InboxEntry[]) => selectAgentPaneNotices(entries, "k", "r", "a").map(entry => entry.card.cardId)
  assert.deepEqual(shown([stop, other]), ["other"], "turn_failed_* is suppressed in the agent pane even without a usage-limit stripe")
  assert.deepEqual(shown([stop, otherStop]), [], "no turn_failed_* notice repeats in the agent pane")
  assert.deepEqual(bannerEntries([stop, other], null).map(entry => entry.card.cardId), ["turn_failed_p1", "other"], "pop-up banners keep turn_failed_* notices")
})

test("the agent pane omits turn_failed_* notices without a usage limit while Notification Center keeps them", async t => {
  const shell = await mount(t)
  const notice = (card_id: string, title: string, body: string | null, created_at_ms: number) => ({ card_id, session_id: "room-1", snoozed_until_ms: null, body: { notice: { card_type: "notify_person_notice_origin_agent", agent_id: "agent-1", agent_name: "reviewer", title, body, link: null, priority: "high", origin: "kernel", created_at_ms, read: false, folded: 0 } } })
  shell.kernel.notices = [
    notice("other", "Look at the report", null, 10),
    notice("turn_failed_p9", "reviewer stopped", "Provider disconnected", 20),
  ]
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  const stack = shell.doc.querySelector("[data-agent-work-stack]")?.textContent ?? ""
  assert.doesNotMatch(stack, /reviewer stopped/)
  assert.doesNotMatch(stack, /Provider disconnected/)
  assert.match(stack, /Look at the report/)
})

test("row 3003: the conversation card is the one place for the agent's own usage stop (no bottom stripe, Cancel while armed, Resume when not, provider name instead of default)", async t => {
  const shell = await mount(t)
  const resetAtMs = Date.now() + 86_400_000
  shell.kernel.usageLimitStop = { prompt_id: "p1", provider: "claude", account_profile: "default", account_label: "default", stopped_at_ms: 1, state: { state: "armed", at_ms: resetAtMs } }
  const notice = (card_id: string, title: string, created_at_ms: number) => ({ card_id, session_id: "room-1", snoozed_until_ms: null, body: { notice: { card_type: "notify_person_notice_origin_agent", agent_id: "agent-1", agent_name: "reviewer", title, body: null, link: null, priority: "high", origin: "kernel", created_at_ms, read: false, folded: 0 } } })
  shell.kernel.notices = [notice("other", "Look at the report", 10), notice("turn_failed_p1", "reviewer stopped", 20)]
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  const stop = (prompt_id: string) => act(async () => {
    shell.kernel.emit({ event: "agent_work_updated", session_id: "room-1", work: { work_id: `task-${prompt_id}`, revision: 2, agent_id: "agent-1", prompt_id, state: "cancelled", reason: "You've hit your weekly limit" } })
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  const stack = () => shell.doc.querySelector("[data-agent-work-stack]")?.textContent ?? ""
  const card = () => shell.doc.querySelector<HTMLElement>("[data-usage-limit-card]")
  await stop("p1")
  assert.equal(shell.doc.querySelectorAll("[data-usage-limit-stripe]").length, 0, "the agent's own stop has no bottom Limit stripe")
  assert.ok(card(), "the conversation card carries the usage stop")
  assert.match(card()!.textContent ?? "", /Usage is over on Claude\. Next try at /)
  assert.doesNotMatch(card()!.textContent ?? "", /\bdefault\b/i)
  const cancelBtn = card()!.querySelector<HTMLButtonElement>('button[data-usage-limit-action="cancel"]')
  assert.ok(cancelBtn, "armed card shows Cancel on its right end")
  assert.equal(cancelBtn.textContent, "Cancel")
  await act(async () => { cancelBtn.click(); await new Promise(resolve => setTimeout(resolve, 25)) })
  const cancelReq = shell.kernel.requests.find(req => Boolean((req.UpdateAgentConfig as { usage_limit?: unknown } | undefined)?.usage_limit)) as { UpdateAgentConfig?: { usage_limit?: unknown } } | undefined
  assert.deepEqual(cancelReq?.UpdateAgentConfig?.usage_limit, { action: "cancel" })

  assert.doesNotMatch(stack(), /weekly limit/)
  assert.doesNotMatch(stack(), /reviewer stopped/)
  assert.match(stack(), /Look at the report/)
  await stop("p2")
  assert.match(stack(), /weekly limit/, "the receipt of another turn stays")
})

test("row 3003: usage card shows Resume when declined or asking, and dispatches resume_when_back", async t => {
  for (const state of [{ state: "declined" as const }, { state: "asking" as const }]) {
    const shell = await mount(t)
    shell.kernel.usageLimitStop = { prompt_id: "p1", provider: "claude", account_profile: "default", account_label: "default", stopped_at_ms: 1, resumes_at_ms: Date.now() + 3_600_000, state }
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
    await shell.openRoom()
    assert.equal(shell.doc.querySelectorAll("[data-usage-limit-stripe]").length, 0)
    const card = shell.doc.querySelector<HTMLElement>(`[data-usage-limit-card="${state.state}"]`)
    assert.ok(card, `${state.state}: card must render`)
    assert.match(card.querySelector(".ap-usage-copy")?.textContent ?? "", /^Usage is over on Claude\.$/)
    assert.doesNotMatch(card.textContent ?? "", /Goes on at|Next try at|\bdefault\b/i)
    const resumeBtn = card.querySelector<HTMLButtonElement>('button[data-usage-limit-action="resume_when_back"]')
    assert.ok(resumeBtn, `${state.state}: card shows Resume`)
    assert.equal(resumeBtn.textContent, "Resume")
    await act(async () => { resumeBtn.click(); await new Promise(resolve => setTimeout(resolve, 25)) })
    const resumeReq = shell.kernel.requests.find(req => Boolean((req.UpdateAgentConfig as { usage_limit?: unknown } | undefined)?.usage_limit)) as { UpdateAgentConfig?: { usage_limit?: unknown } } | undefined
    assert.deepEqual(resumeReq?.UpdateAgentConfig?.usage_limit, { action: "resume_when_back" })
  }
})

test("row 2979: armed usage-limit agent is not Error in header or Room summary; asking shows 'Usage over'; narrow multi-choice card stacks buttons full width", async t => {
  // 1) Armed ("goes on by itself"): no Error label, no error dot, no "error" in Room summary
  {
    const shell = await mount(t)
    const resetAtMs = Date.now() + 3_600_000
    shell.kernel.lastCompletedTurnOutcome = { kind: "usage_limit", retryable: false, reason: "Usage is over on Work Pro." }
    shell.kernel.usageLimitStop = { prompt_id: "p1", provider: "claude", account_profile: "work", account_label: "Work Pro", stopped_at_ms: 1, resumes_at_ms: resetAtMs, state: { state: "armed", at_ms: resetAtMs } }
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
    await shell.openRoom()
    const head = shell.doc.querySelector(".agent-head")?.textContent ?? ""
    assert.doesNotMatch(head, /Error|Usage over/, "armed agent header must not say Error or Usage over")
    assert.ok(shell.doc.querySelector(".agent-head .agent-dot.error") === null, "armed agent header must not show red error dot")
    const summary = shell.doc.querySelector(".room-agent-summary")?.textContent ?? ""
    assert.doesNotMatch(summary, /\berror\b/i, "armed agent must not be counted as an error in the Room bottom line")
    const actions = shell.doc.querySelector<HTMLElement>("[data-usage-limit-card='armed'] .ap-usage-actions")
    assert.ok(actions, "armed card renders Cancel action")
    assert.equal(actions.dataset.usageChoices, undefined, "single Cancel button does not force full-width multi-choice stack")
  }

  // 2) Asking (person must choose): header says "Usage over" instead of "Error", and narrow multi-choice buttons stretch full width
  {
    const shell = await mount(t)
    shell.kernel.lastCompletedTurnOutcome = { kind: "usage_limit", retryable: false, reason: "Usage is over on Work Pro." }
    shell.kernel.usageLimitStop = { prompt_id: "p1", provider: "claude", account_profile: "work", account_label: "Work Pro", stopped_at_ms: 1, state: { state: "asking" } }
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
    await shell.openRoom()
    const headLabel = shell.doc.querySelector(".agent-head .agent-dot-labeled")
    assert.ok(headLabel, "asking agent header shows a status label")
    assert.equal(headLabel.textContent, "Usage over", "asking usage-limit header must say 'Usage over', not 'Error'")
  }

  // 3) Narrow 390px multi-choice CSS contract: buttons stack full-width instead of ragged widths
  assert.match(
    paneStyles,
    /@container\s*\(max-width:\s*440px\)\s*\{[^}]*\.ap-error-final\[data-usage-limit-card\]\s*>\s*\.ap-usage-actions\[data-usage-choices="multi"\][^}]*flex-direction:\s*column[^}]*align-items:\s*stretch/,
    "narrow multi-choice usage card must stack choices cleanly in one column",
  )
  assert.match(
    paneStyles,
    /\.ap-error-final\[data-usage-limit-card\]\s*>\s*\.ap-usage-actions\[data-usage-choices="multi"\]\s+\.ap-btn\s*\{[^}]*width:\s*100%/,
    "narrow multi-choice usage card buttons must span full card width",
  )
})
