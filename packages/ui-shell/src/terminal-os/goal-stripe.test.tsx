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
import { mount } from "./shell-test-support.js"

const queueChanges = createStore<readonly []>([])

test("Row 1477 blocked goal stripe shows why it blocked and owner-only Resume, Edit, and Cancel controls using real goal id and revision", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div class="shell"><div id="app"></div></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  const calls: string[] = []
  const agent = { kernelId: "k", sessionId: "r", agentId: "a" } as AgentRef
  const blockedGoal: RoomBanner = {
    id: "goal:goal:g-vfall",
    label: "/goal · BLOCKED",
    text: "Keep shipping video latency fixes",
    need: "Provider overloaded (retried 3 times). Use Resume to retry, or Edit/Cancel.",
    goal: {
      id: "goal:g-vfall",
      revision: 14,
      state: "blocked",
      paused: false,
      reason: "Provider overloaded (retried 3 times). Use Resume to retry, or Edit/Cancel.",
    },
  }
  const navigator = {
    prompts: {
      queueChanges,
      resumeGoal: async (_agent: AgentRef, goal: { readonly id: string; readonly revision: number }) => { calls.push(`resume:${goal.id}@${goal.revision}`) },
      editGoal: async (_agent: AgentRef, goal: { readonly id: string; readonly revision: number }, objective: string) => { calls.push(`edit:${goal.id}@${goal.revision}:${objective}`) },
      cancelGoal: async (_agent: AgentRef, goal: { readonly id: string; readonly revision: number }) => { calls.push(`cancel:${goal.id}@${goal.revision}`) },
    },
  } as unknown as Navigator

  // Non-owner sees why it blocked, with zero owner-only controls.
  await act(async () => root.render(<RoomWork navigator={navigator} agent={agent} name="vfall" banners={[blockedGoal]} canControlGoal={false} />))
  const nonOwnerRow = dom.window.document.querySelector('[data-banner-id="goal:goal:g-vfall"]')!
  assert.match(nonOwnerRow.textContent ?? "", /Provider overloaded \(retried 3 times\)/)
  assert.ok(!nonOwnerRow.querySelector('[data-action="resume-goal"]'))
  assert.ok(!nonOwnerRow.querySelector('[data-action="edit-goal"]'))
  assert.ok(!nonOwnerRow.querySelector('[data-action="cancel-goal"]'))

  // Read-only sub-agent pane also shows zero controls even when canControlGoal is passed.
  await act(async () => root.render(<RoomWork navigator={navigator} agent={agent} name="vfall" banners={[blockedGoal]} readOnly canControlGoal />))
  const readOnlyRow = dom.window.document.querySelector('[data-banner-id="goal:goal:g-vfall"]')!
  assert.ok(!readOnlyRow.querySelector('[data-action="resume-goal"]'))
  assert.ok(!readOnlyRow.querySelector('[data-action="edit-goal"]'))
  assert.ok(!readOnlyRow.querySelector('[data-action="cancel-goal"]'))

  // Owner sees why it blocked + Resume, Edit, Cancel wired to real goal id and revision.
  await act(async () => root.render(<RoomWork navigator={navigator} agent={agent} name="vfall" banners={[blockedGoal]} canControlGoal />))
  const ownerRow = dom.window.document.querySelector('[data-banner-id="goal:goal:g-vfall"]')!
  assert.match(ownerRow.querySelector("[data-goal-reason]")?.textContent ?? "", /Provider overloaded \(retried 3 times\)/)
  await act(async () => ownerRow.querySelector<HTMLButtonElement>('[data-action="resume-goal"]')!.click())
  await act(async () => ownerRow.querySelector<HTMLButtonElement>('[data-action="edit-goal"]')!.click())
  const textarea = dom.window.document.querySelector<HTMLTextAreaElement>('[data-goal-editor="goal:g-vfall"] textarea')!
  assert.equal(textarea.value, "Keep shipping video latency fixes")
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLTextAreaElement.prototype, "value")!.set!
    setter.call(textarea, "Ship video latency fixes and verify")
    textarea.dispatchEvent(new dom.window.Event("input", { bubbles: true }))
  })
  await act(async () => dom.window.document.querySelector<HTMLButtonElement>('[data-goal-editor="goal:g-vfall"] [data-action="save-goal-edit"]')!.click())
  await act(async () => ownerRow.querySelector<HTMLButtonElement>('[data-action="cancel-goal"]')!.click())
  assert.deepEqual(calls, [
    "resume:goal:g-vfall@14",
    "edit:goal:g-vfall@14:Ship video latency fixes and verify",
    "cancel:goal:g-vfall@14",
  ])

  // Desktop click on goal stripe opens full objective + block reason + owner controls.
  await act(async () => ownerRow.querySelector<HTMLButtonElement>('[data-action="inspect-work"]')!.click())
  const detail = dom.window.document.querySelector('[data-work-detail="goal:goal:g-vfall"]')!
  assert.equal(detail.querySelector('[data-goal-full-objective="goal:g-vfall"]')?.textContent, "Keep shipping video latency fixes")
  assert.match(detail.querySelector("[data-goal-reason]")?.textContent ?? "", /Provider overloaded \(retried 3 times\)/)
  assert.ok(detail.querySelector('[data-action="resume-goal"]'))
  assert.ok(detail.querySelector('[data-action="edit-goal"]'))
  assert.ok(detail.querySelector('[data-action="cancel-goal"]'))

  // Running goal exposes owner-only Pause + Edit + Cancel (no Resume).
  const runningGoal: RoomBanner = {
    id: "goal:goal:g-run",
    label: "/goal · WORKING",
    text: "Run full regression suite",
    goal: { id: "goal:g-run", revision: 3, state: "working", paused: false },
  }
  const pauseNav = {
    prompts: {
      queueChanges,
      pauseGoal: async (_agent: AgentRef, goal?: { readonly id: string; readonly revision: number }) => { calls.push(`pause:${goal?.id}@${goal?.revision}`) },
      resumeGoal: async () => {},
      editGoal: async () => {},
      cancelGoal: async () => {},
    },
  } as unknown as Navigator
  await act(async () => root.render(<RoomWork navigator={pauseNav} agent={agent} name="vfall" banners={[runningGoal]} canControlGoal />))
  const runRow = dom.window.document.querySelector('[data-banner-id="goal:goal:g-run"]')!
  assert.ok(!runRow.querySelector('[data-action="resume-goal"]'))
  await act(async () => runRow.querySelector<HTMLButtonElement>('[data-action="pause-goal"]')!.click())
  assert.equal(calls.at(-1), "pause:goal:g-run@3")
})

test("Row 1477 phone blocked goal sheet shows why it blocked and lets the Room owner resume without typing raw ids", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await act(async () => {
    shell.kernel.emit({
      event: "agent_work_updated",
      session_id: "room-1",
      work: {
        work_id: "task-1",
        revision: 7,
        agent_id: "agent-1",
        state: "blocked",
        reason: "Provider overloaded (retried 3 times).",
        goal: { id: "goal:task-1", objective: "Finish the audit", paused: false },
      },
    })
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  await shell.click("[data-banner-id='goal:goal:task-1'] [data-action='inspect-work']")
  const detail = shell.doc.querySelector("[data-work-detail='goal:goal:task-1']")!
  assert.match(detail.textContent ?? "", /Finish the audit/)
  assert.match(detail.querySelector("[data-goal-reason]")?.textContent ?? "", /Provider overloaded/)
  assert.ok(detail.querySelector("[data-action='resume-goal']"))
  assert.ok(detail.querySelector("[data-action='edit-goal']"))
  assert.ok(detail.querySelector("[data-action='cancel-goal']"))
})

test("Row 1728 phone goal sheet says why Resume was refused, where the person pressed it", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await act(async () => {
    shell.kernel.emit({
      event: "agent_work_updated",
      session_id: "room-1",
      work: { work_id: "task-1", revision: 7, agent_id: "agent-1", state: "blocked", reason: "Paused by you.", goal: { id: "goal:task-1", objective: "Finish the audit", paused: true } },
    })
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  await shell.click("[data-banner-id='goal:goal:task-1'] [data-action='inspect-work']")
  const detail = () => shell.doc.querySelector("[data-work-detail='goal:goal:task-1']")!
  const press = async () => {
    await shell.click("[data-work-detail] [data-action='resume-goal']")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  }
  assert.ok(!detail().querySelector("[data-goal-problem]"))
  shell.kernel.submitRefusal = "The agent is still starting. Wait until it has started, then press Resume again"
  await press()
  const problem = detail().querySelector("[data-goal-problem]")
  assert.equal(problem?.textContent, "Couldn’t resume goal: The agent is still starting. Wait until it has started, then press Resume again.")
  assert.equal(problem?.getAttribute("role"), "alert")
  assert.ok(detail().querySelector(".work-actions")!.compareDocumentPosition(problem!) & 4, "below the buttons, so they stay where they are")
  assert.equal((shell.doc.body.textContent ?? "").split("still starting").length - 1, 1, "said once, not also behind the sheet")
  shell.kernel.submitRefusal = null
  shell.kernel.startedPromptId = "prompt-2"
  await press()
  assert.ok(!shell.doc.querySelector("[data-goal-problem]"), "gone once Resume is accepted")
})
