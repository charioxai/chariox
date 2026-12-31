// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { readRoomSnapshot } from "../room/room-state.js"

// MP-08 / MP-09 / MP-10 / MP-11: a card payment is one of the asking agent's Room decisions, kept by its id in every snapshot.
const choices = [{ id: "allow", label: "Allow once", reply: "allow", requires_passkey: true }, { id: "cancel", label: "Cancel", reply: "cancel", style: "danger" }]
const payment = { origin: "https://shop.example", entry: "Company card", card_last4: "4242", card_brand: "Visa", agent_claim: { merchant: "Example Shop", amount: "12.50", currency: "EUR" }, requested_by_agent_id: "a1", session_id: "room-1" }
const card = (id: string, extra: Record<string, unknown> = {}) => ({ surface: "card", card_type: "vault_payment_approval", id, agent_id: "a1", kind: "choice", level: "critical", title: "Use payment card", message: "Allow Company card to be used at https://shop.example?", requested_at_ms: 5, timeout_sec: 86400, choices, payment, ...extra })
const snapshot = (...active_interactions: unknown[]) => recordedSessionStateReply({ session: { id: "room-1", title: "Shop", owner_user_id: "local", agents: [{ id: "a1", name: "Buyer", provider: "codex", model: "m", status: "running" }], active_interactions }, agent_activity: {} })

test("a card decision in the Room carries its payment; a malformed one shows no payment", () => {
  const { interactions } = readRoomSnapshot(snapshot(
    card("vault-card-1"),
    card("vault-card-2", { payment: { origin: "not an origin", entry: "Company card" } }),
    card("vault-card-3", { payment: { ...payment, agent_claim: { amount: "12,50" } } }),
    card("question-4"),
  ), "room-1")
  assert.deepEqual(interactions.map(interaction => [interaction.id, interaction.shownInAgentId, interaction.payment ?? null]), [
    ["question-4", "a1", null],
    ["vault-card-1", "a1", { origin: "https://shop.example", entry: "Company card", cardLast4: "4242", cardBrand: "Visa", merchant: "Example Shop", amount: "12.50", currency: "EUR" }],
    ["vault-card-2", "a1", null],
    ["vault-card-3", "a1", null],
  ].sort((a, b) => String(a[0]).localeCompare(String(b[0]))))
  assert.deepEqual(interactions.find(interaction => interaction.id === "vault-card-1")!.choices.map(choice => [choice.id, choice.requiresPasskey, choice.style]), [["allow", true, null], ["cancel", false, "danger"]])
})

test("a claim the agent left out stays absent", () => {
  const { interactions } = readRoomSnapshot(snapshot(card("vault-card-1", { payment: { origin: "https://shop.example", entry: "Company card" } })), "room-1")
  const bare = interactions[0]!.payment!
  assert.deepEqual([bare.merchant, bare.amount, bare.currency, bare.cardLast4, bare.cardBrand], [null, null, null, null, null])
})

test("two payments at once are two decisions, both kept until the kernel drops one", () => {
  const both = readRoomSnapshot(snapshot(card("vault-card-1"), card("vault-card-2", { requested_at_ms: 6 })), "room-1").interactions
  assert.deepEqual(both.map(interaction => interaction.id), ["vault-card-1", "vault-card-2"])
  const after = readRoomSnapshot(snapshot(card("vault-card-2", { requested_at_ms: 6 })), "room-1").interactions
  assert.deepEqual(after.map(interaction => interaction.id), ["vault-card-2"])
})
