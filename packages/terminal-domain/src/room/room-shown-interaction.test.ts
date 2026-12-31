// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { readRoomSnapshot } from "./room-state.js"

// A projected Room: the room agent "r" and an agent "o" are listed; the sub-agent "c" is hidden.
const state = (interactions: unknown[]) => recordedSessionStateReply({ session: { id: "room", agents: [{ id: "r" }, { id: "o" }], active_interactions: interactions }, agent_activity: {} })
const card = (id: string, agentId: string, shownIn: string | null, at: number) => ({ surface: "card", card_type: "provider_native_permission", id, agent_id: agentId, asker_name: `name-${agentId}`, ...(shownIn ? { shown_in_agent_id: shownIn } : {}), kind: "permission", message: "Run the tests?", requested_at_ms: at, choices: [{ id: "yes", label: "Allow once" }] })

test("a sub-agent's decision the user holds is listed with the agent that shows it and keeps the asker's identity", () => {
  const room = readRoomSnapshot(state([card("card-c", "c", "r", 1)]), "room")
  const [shown, other] = room.agents
  assert.deepEqual(shown?.interactions?.map(item => item.id), ["card-c"])
  assert.equal(other?.interactions, undefined)
  assert.equal(room.interactions[0]?.askerName, "name-c")
  assert.deepEqual(room.interactions.map(item => [item.id, item.agentId, item.shownInAgentId]), [["card-c", "c", "r"]])
})

test("a card without a shown-in agent stays with the agent that asks; two cards queue in request order", () => {
  const room = readRoomSnapshot(state([card("child", "c", "r", 2), card("own", "r", null, 1)]), "room")
  assert.deepEqual(room.agents[0]?.interactions?.map(item => item.id), ["child", "own"])
  assert.deepEqual(room.interactions.map(item => item.id), ["own", "child"])
  assert.equal(room.interactions[0]?.shownInAgentId, "r")
})

test("a sub-agent's card the kernel shows in no listed pane has no card for the room agent", () => {
  const room = readRoomSnapshot(state([card("held", "c", null, 1)]), "room")
  assert.equal(room.agents[0]?.interactions, undefined)
  assert.ok(room.agents.every(agent => agent.interactions === undefined))
})

test("row 2995: readInteraction keeps agent_id when related_agent_id is null and shown_in_agent_id is the parent", () => {
  const room = readRoomSnapshot(recordedSessionStateReply({
    session: {
      id: "room",
      agents: [{ id: "agent-juniper", alias: "Juniper" }],
      active_interactions: [{
        surface: "card",
        card_type: "Question",
        id: "card-fern",
        agent_id: "agent-fern",
        related_agent_id: null,
        shown_in_agent_id: "agent-juniper",
        asker_name: "Fern",
        kind: "choice",
        level: "info",
        title: "Orchard",
        message: "Which fruit grows here?",
        requested_at_ms: 1,
        choices: [{ id: "pear", label: "Pear" }, { id: "plum", label: "Plum" }],
      }],
    },
    agent_activity: { "agent-juniper": { working: false, waiting: false, unread_idle_output: false, status: "idle" } },
  }), "room")
  const [juniper] = room.agents
  assert.equal(juniper?.interactions?.[0]?.id, "card-fern")
  assert.equal(juniper?.interactions?.[0]?.agentId, "agent-fern")
  assert.equal(juniper?.interactions?.[0]?.shownInAgentId, "agent-juniper")
  assert.equal(room.interactions[0]?.agentId, "agent-fern")
  assert.equal(room.interactions[0]?.shownInAgentId, "agent-juniper")
})
