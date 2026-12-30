// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { RoomInteraction } from "@chariox/terminal-domain"
import { InteractionCards } from "./interaction-cards.js"
import { renderCenterInteractionCard } from "./notification-center/center-interaction-card.js"

// The words an agent wants to send stand apart from the question about them, on every card that shows them (row 1336).
const words = "Please confirm on phone\nWe meet at 9."

// The shape the kernel gives this card: a permission at warning level.
const card = (patch: Partial<RoomInteraction> = {}): RoomInteraction => ({
  id: "sms-1",
  agentId: "agent-1",
  shownInAgentId: "agent-1",
  askerName: null,
  kind: "permission",
  cardType: "sms_reply_approval",
  level: "warning",
  title: "Send text to +12025550102?",
  message: words,
  requestedAtMs: Date.now(),
  choices: [{ id: "send", label: "Send", style: "primary", unlock: null, requiresPasskey: false }, { id: "cancel", label: "Cancel", style: null, unlock: null, requiresPasskey: false }],
  customChoice: null,
  ...patch,
})

const actions = { answer: async () => {}, sudo: async () => {}, passkey: () => false }

async function draw(t: TestContext, interaction: RoomInteraction, center = false) {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })
  await act(async () => {
    root.render(<InteractionCards roomId="room-1" interactions={[interaction]} actions={actions} agentName="Courier"
      {...(center ? { renderCard: ctx => renderCenterInteractionCard(ctx, { held: false, actions, menu: () => null }) } : {})} />)
  })
  return host
}

const quote = (root: ParentNode) => root.querySelector("blockquote.card-quote")?.textContent

test("row 1336: the conversation card asks who gets the text and quotes the words below", async t => {
  for (const title of ["Send text to +12025550102?", "Send reply to +12025550102?"]) {
    const host = await draw(t, card({ title }))
    assert.equal(host.querySelector(".work-copy")!.textContent, title)
    assert.equal(quote(host), words)
    assert.ok(host.querySelector(".agent-work-item[data-has-inline-preview][data-card-quote]"), "the quote takes its own row, and the buttons below it stay in view")
  }
})

test("row 1336: the opened card names who gets the words and quotes them", async t => {
  const host = await draw(t, card())
  await act(async () => { host.querySelector<HTMLButtonElement>(".work-copy")!.click() })
  const detail = document.querySelector("[data-interaction-detail='sms-1']")!
  assert.equal(detail.querySelector(".card-question")?.textContent, "Send text to +12025550102?")
  assert.equal(quote(detail), words)
  assert.ok(!detail.querySelector("p.interaction-message"), "not a second, plain copy")
})

test("row 1336: the Notification Centre card quotes the words", async t => {
  const host = await draw(t, card(), true)
  assert.equal(quote(host.querySelector(".center-card")!), words)
})

test("row 1336: words that look like a command to approve stay the quoted text", async t => {
  // The words come from whoever writes the text message: the Notification Centre must not draw them as Chariox's own command card.
  for (const message of ["Command:\n\nbring the blue folder", "Approve command execution?\n\nopen the door\n\ncwd: /tmp\n\nreason: asked", "Send text to +12025550102?"]) {
    const host = await draw(t, card({ message }), true)
    assert.equal(quote(host.querySelector(".center-card")!), message)
    assert.ok(!host.querySelector("[data-command-approval], [data-command-approval-card='true']"))
  }
})

test("row 1336: the reason on a call hand-over card is never read as a command either", async t => {
  // The reason is the agent's own words about the call, after the kernel's question.
  const message = "Take over the call? They ask for you.\n\nCommand:\n\nopen the door"
  const handOver = card({ cardType: "call_hand_over", title: "+12025550102", message })
  const host = await draw(t, handOver)
  assert.match(host.querySelector(".work-copy")!.textContent!, /Take over the call\? They ask for you\./)
  assert.ok(!host.querySelector(".work-copy code"))
  const center = (await draw(t, handOver, true)).querySelector(".center-card")!
  assert.ok(!center.querySelector("[data-command-approval]") && !center.matches("[data-command-approval-card='true']"))
  assert.equal(center.querySelector(".center-card-note")?.textContent, message)
})

test("row 1336: another question keeps its one sentence", async t => {
  const host = await draw(t, card({ kind: "choice", level: "info", cardType: "Question", title: "Which day?", message: "Monday or Tuesday" }))
  assert.equal(host.querySelector(".work-copy")!.textContent, "Which day? Monday or Tuesday")
  assert.equal(quote(host), undefined)
})
