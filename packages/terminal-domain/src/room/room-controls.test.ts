// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { paneDecisions, readRoomSnapshot } from "./room-state.js"
import { sudoDecision } from "./test-support.js"

test("MP-08 work rows obey the kernel queue controls and permissions use the kernel choices", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: "Next" }] } }, active_interactions: [{ surface: "card", card_type: "provider_native_permission", id: "i", agent_id: "a", kind: "permission", title: "Run command", message: "pnpm test", requested_at_ms: 1000, choices: [{ id: "yes", label: "Allow once", reply: "y", style: "primary" }] }] }, agent_activity: { a: { queued_prompt_controls: { q: { can_steer: true, can_cancel: false } } } } }), "r")
  assert.equal(snapshot.agents[0]?.banners[0]?.canSteer, true)
  assert.equal(snapshot.agents[0]?.banners[0]?.canCancel, false)
  assert.deepEqual(snapshot.agents[0]?.interactions?.[0], { agentId: "a", cardType: "provider_native_permission", id: "i", title: "Run command", message: "pnpm test", freshPasskey: false, requestedAtMs: 1000, choices: [{ id: "yes", label: "Allow once", style: "primary", requiresPasskey: false }] })
})

test("A question with Cancel and a custom input keeps the input and its kernel limits", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }], active_interactions: [{ surface: "card", card_type: "provider_native_permission", id: "i", agent_id: "a", kind: "choice", title: "Codex login", message: "Enter the passphrase", requested_at_ms: 1, choices: [{ id: "cancel", label: "Cancel", reply: "cancel", style: "secondary" }], custom_choice: { id: "passphrase", label: "Passphrase", placeholder: "Account passphrase", min_length: 8, max_length: 64, input_kind: "secret" } }, { surface: "card", card_type: "provider_native_permission", id: "j", agent_id: "a", kind: "choice", message: "Name it", requested_at_ms: 2, choices: [], custom_choice: { id: "name", label: "Name" } }] }, agent_activity: { a: {} } }), "r")
  assert.deepEqual(snapshot.agents[0]?.interactions?.map(item => item.custom), [
    { id: "passphrase", label: "Passphrase", placeholder: "Account passphrase", minLength: 8, maxLength: 64, secret: true },
    { id: "name", label: "Name", placeholder: "", minLength: 1, maxLength: null, secret: false },
  ])
})

test("MP-08 an absent queue control never invents a Send now permission", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: "Next" }] } } }, agent_activity: { a: {} } }), "r")
  assert.equal(snapshot.agents[0]?.banners[0]?.canSteer, false)
})


test("A kernel-operation decision stays in the Room, keeps its passkey choice, and shows in its agent's pane", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a", alias: "Reviewer" }, { id: "b", alias: "Builder" }], active_interactions: [sudoDecision, { surface: "card", card_type: "provider_native_permission", id: "pick", kernel_operation_id: "op-2", kind: "choice", message: "Pick a file", requested_at_ms: 6, choices: [{ id: "cancel", label: "Cancel" }] }] }, agent_activity: { a: {}, b: {} } }), "r")
  assert.equal(snapshot.agents.some(agent => agent.interactions), false, "no agent subject is invented")
  assert.deepEqual(snapshot.decisions[0], { cardType: "sudo_task_approval", id: "sudo-entry-1", title: "Run one sudo task", message: sudoDecision.message, freshPasskey: true, requestedAtMs: 5, agentName: "Builder", sudoRequest: sudoDecision.sudo_request, choices: [{ id: "refuse", label: "Refuse", style: "secondary", requiresPasskey: false }, { id: "approve", label: "Approve", style: "secondary", requiresPasskey: true }] })
  assert.deepEqual(paneDecisions(snapshot.agents, snapshot.decisions), { a: [snapshot.decisions[1]], b: [snapshot.decisions[0]] }, "an unattributed decision shows in the first pane")
})

// Landing 8 item 6: the App install approval is a popup of the owner's terminals, so no pane holds it as a card.
test("an App install approval is not a decision card of the Room it was started in", () => {
  const install = { surface: "card", card_type: "app_install", id: "app_install_1", kernel_operation_id: "install:inst-1", kind: "choice", level: "critical", title: "Install App", message: "Install this App?", requested_at_ms: 5, choices: [{ id: "approve", label: "Install", reply: "approve" }, { id: "decline", label: "Cancel", reply: "decline" }] }
  const response = recordedSessionStateReply({ session: { id: "room-1", alias: "Room", owner_user_id: "local", agents: [], active_interactions: [sudoDecision, install] }, agent_activity: {} })
  assert.deepEqual(readRoomSnapshot(response, "room-1").decisions.map(decision => decision.id), [sudoDecision.id])
})
