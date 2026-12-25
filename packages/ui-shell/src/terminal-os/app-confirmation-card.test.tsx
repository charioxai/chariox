// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import { mount } from "./shell-test-support.js"

const card = (extra: Record<string, unknown> = {}, frame: Record<string, unknown> = {}) => ({
  surface: "card", card_type: "app_view_confirmation", id: "app-confirm-1", agent_id: "agent-1", kind: "choice", level: "warning",
  title: "Mail: Send mail?", message: "Someone else will receive or see it.", requested_at_ms: 1,
  choices: [{ id: "confirm", label: "Send", reply: "confirm", style: "primary" }, { id: "always", label: "Always for this agent", reply: "always", style: "secondary" }, { id: "cancel", label: "No", reply: "cancel", style: "secondary" }],
  app_confirmation: { installation_id: "inst-mail", app_id: "com.chariox.mail", app_name: "Mail", publisher_id: "com.chariox", publisher_name: "Chariox", action_name: "mail_send", group_name: "Send mail", labels: ["reaches_people"], input: "{\n  \"draftId\": \"d1\"\n}", ...frame },
  ...extra,
})
type Shell = Awaited<ReturnType<typeof mount>>
const show = async (shell: Shell, interaction: ReturnType<typeof card>) => {
  shell.kernel.interactions = [interaction]
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1063 }) })
  await shell.openRoom()
  await act(async () => { shell.kernel.emit({ event: "runtime_interactions_changed", session_id: "room-1", active_interactions: shell.kernel.interactions } as never) })
  const shown = shell.doc.querySelector<HTMLElement>("article[data-interaction-id='app-confirm-1']")
  assert.ok(shown, "the card is in the agent's pane")
  return shown
}
const choices = (shown: HTMLElement) => [...shown.querySelectorAll("[data-choice-id]")].map(button => [button.getAttribute("data-choice-id"), button.textContent])

test("row 1769: the card names the App and the kind of action, says what it does to the world and takes all three answers", async t => {
  const shell = await mount(t)
  const shown = await show(shell, card({}, { preview: [{ label: "To", value: "sam@example.com" }] }))
  assert.match(shown.textContent ?? "", /Mail: Send mail\?/)
  assert.deepEqual([...shown.querySelectorAll("[data-app-inline-preview] > div")].map(row => row.textContent), ["Tosam@example.com", "NoteSomeone else will receive or see it."])
  assert.deepEqual(choices(shown), [["confirm", "Send"], ["always", "Always for this agent"], ["cancel", "No"]])
  await shell.click("article[data-interaction-id='app-confirm-1'] [data-choice-id='always']")
  const answer = shell.kernel.requests.find(request => "RespondToInteraction" in request)?.RespondToInteraction as { choice_id: string } | undefined
  assert.equal(answer?.choice_id, "always")
})

test("row 1769: an App without rows shows the call's input, and the card still takes every answer", async t => {
  const shell = await mount(t)
  const shown = await show(shell, card())
  assert.match(shown.querySelector("[data-app-inline-preview]")?.textContent ?? "", /"draftId": "d1"/)
  assert.equal(choices(shown).length, 3)
  await shell.click("article[data-interaction-id='app-confirm-1'] [data-action='read-interaction']")
  const detail = shell.doc.querySelector<HTMLElement>("[data-interaction-detail='app-confirm-1']")
  assert.ok(detail)
  assert.match(detail.querySelector("[data-app-technical-details]")?.textContent ?? "", /mail_send/)
  assert.deepEqual([...detail.querySelectorAll<HTMLButtonElement>("[data-choice-id]")].map(button => button.disabled), [false, false, false])
})
