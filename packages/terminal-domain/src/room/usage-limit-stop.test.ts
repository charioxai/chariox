// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { clearProviderRegistry, registeredProviders, setProviderRegistry } from "../launch/provider-catalog.js"
import type { ProviderAccountProfile } from "../provider-accounts/types.js"
import { readRoomSnapshot } from "./room-state.js"
import { isStripeUsageLimitCard, readUsageLimit, usageLimitAccountLabel, usageLimitAlternatives, usageLimitWording, type RoomUsageLimit } from "./usage-limit-stop.js"

const stop = (state: unknown, extra: Record<string, unknown> = {}) => ({ prompt_id: "p1", provider: "codex", account_profile: "work", account_label: "Work", stopped_at_ms: 1_000, resumes_at_ms: Date.UTC(2026, 10, 15, 14, 5), state, ...extra })
const snapshot = (usage_limit_stop?: unknown) => recordedSessionStateReply({ session: { id: "r", alias: "Room", agents: [{ id: "a", alias: "one", provider: "codex", model: "gpt-0-demo", ...(usage_limit_stop === undefined ? {} : { usage_limit_stop }) }] }, agent_activity: { a: {} } })

test("an agent the kernel stopped on a usage limit carries what the stripe shows", () => {
  const asking = readRoomSnapshot(snapshot(stop({ state: "asking" })), "r").agents[0]!.usageLimit
  assert.deepEqual(asking, { promptId: "p1", provider: "codex", accountProfile: "work", accountLabel: "Work", resumesAtMs: Date.UTC(2026, 10, 15, 14, 5), decision: { state: "asking" } })
  const armed = readRoomSnapshot(snapshot(stop({ state: "armed", at_ms: Date.UTC(2026, 10, 15, 14, 6) })), "r").agents[0]!.usageLimit
  assert.deepEqual(armed?.decision, { state: "armed", atMs: Date.UTC(2026, 10, 15, 14, 6) })
})

test("a stop the person left paused still says paused; a resuming one, a missing stop and an unknown state show nothing", () => {
  assert.deepEqual(readUsageLimit(stop({ state: "declined" }))?.decision, { state: "declined" })
  for (const value of [stop({ state: "resuming", since_ms: 5 }), stop({ state: "later" }), stop({ state: "armed" }), null, "x"]) assert.equal(readUsageLimit(value), undefined, JSON.stringify(value))
  assert.equal(readRoomSnapshot(snapshot(), "r").agents[0]!.usageLimit, undefined)
  assert.equal(readUsageLimit(stop({ state: "asking" }, { resumes_at_ms: null }))?.resumesAtMs, null)
})

const limit = (decision: RoomUsageLimit["decision"], resumesAtMs: number | null = Date.UTC(2026, 10, 15, 14, 5)): RoomUsageLimit => ({ promptId: "p1", provider: "codex", accountProfile: "work", accountLabel: "Work", resumesAtMs, decision })

test("the row says paused and when usage resets, in the time form the client gives it", () => {
  const time = (atMs: number) => `<${atMs}>`
  assert.equal(usageLimitWording(limit({ state: "asking" }, 5), time), "Paused, Work hit its usage limit, resets <5>")
  assert.equal(usageLimitWording(limit({ state: "asking" }, null), time), "Paused, Work hit its usage limit")
  const at = Date.UTC(2026, 10, 16, 0, 7)
  assert.equal(usageLimitWording(limit({ state: "armed", atMs: at }, at), time, at - 1), `Resets <${at}>`)
  assert.equal(usageLimitWording(limit({ state: "armed", atMs: at }, null), time, at - 1), `Next try at <${at}>`)
  assert.equal(usageLimitWording(limit({ state: "armed", atMs: at }, at - 100), time, at - 1), `Next try at <${at}>`)
  for (const reset of [null, at - 100, at, at + 100]) {
    assert.equal(usageLimitWording(limit({ state: "armed", atMs: at }, reset), time, at), "Trying again soon", "a due attempt alone does not confirm capacity")
  }
  assert.equal(usageLimitWording(limit({ state: "declined" }), time, at), "Paused")
  assert.equal(usageLimitWording(limit({ state: "declined" }, at), time, at - 1), `Paused, resets <${at}>`, "the turn itself no longer says when")
})

const profile = (profile_id: string, label: string, extra: Partial<ProviderAccountProfile> = {}): ProviderAccountProfile => ({ owner_user_id: "u", provider: "codex", profile_id, label, origin: "linked", is_default: false, auth_state: "authenticated", ...extra })
// The picker blocks an account only when its allowance and its credits are both used up.
const exhausted = { availability: "available", meters: [{ meter_id: "5h", label: "5h", kind: "rolling_limit", state: "exhausted", resets_at_ms: Date.now() + 3_600_000 }, { meter_id: "credits", label: "Credits", kind: "credit_balance", state: "exhausted" }] } as const

test("another signed-in account of the same provider that has room is offered; the stopped, signed-out, exhausted and other-provider ones are not", () => {
  const accounts = [profile("work", "Work"), profile("home", "Home"), profile("out", "Out", { auth_state: "not_configured" }), profile("full", "Full", { usage: exhausted }), profile("c", "Claude", { provider: "claude" }), profile("default", "Main", { is_default: true })]
  assert.deepEqual(usageLimitAlternatives(limit({ state: "asking" }), "gpt-0-demo", accounts, Date.now()).map(account => [account.profileId, account.label]), [["home", "Home"], ["default", "Main"]])
})

test("the kernel's default account is the stopped one when the stop names it as default", () => {
  const accounts = [profile("codex-1", "Main", { is_default: true }), profile("home", "Home")]
  assert.deepEqual(usageLimitAlternatives({ ...limit({ state: "asking" }), accountProfile: "default" }, null, accounts, Date.now()).map(account => account.profileId), ["home"])
  assert.deepEqual(usageLimitAlternatives(limit({ state: "armed", atMs: 1 }), null, accounts, Date.now()), [], "a decided stop offers nothing to continue on")
})

test("a usage stop stays in its existing paused status without an automatic reset card", () => {
  const snap = (id: string) => recordedSessionStateReply({ session: { id: "r", alias: "Room", agents: [{ id: "a", alias: "one", provider: "codex", model: "gpt-0-demo", usage_limit_stop: stop({ state: "asking" }) }], active_interactions: [{ surface: "hidden", id, kernel_operation_id: id, related_agent_id: "a", title: "Usage is back", message: "one: usage is back.", choices: [{ id: "resume_when_back", label: "Resume", style: "primary" }, { id: "not_now", label: "Leave paused", style: "secondary" }], requested_at_ms: 1 }] }, agent_activity: { a: {} } })
  const back = readRoomSnapshot(snap("usage-limit-a-1000-0-back"), "r")
  assert.deepEqual(back.decisions.map(decision => decision.id), [])
  assert.equal(isStripeUsageLimitCard("usage-limit-a-1000-0-back"), true, "usage-limit decisions never surface as cards")
  assert.deepEqual(back.agents[0]!.usageLimit, limit({ state: "asking" }), "display changes never decide the actual stop or suppress stripe controls")
  const atStop = readRoomSnapshot(snap("usage-limit-a-1000-0"), "r")
  assert.deepEqual(atStop.decisions.map(decision => decision.id), [], "the decision the stripe carries is not a second card")
  assert.equal(isStripeUsageLimitCard("usage-limit-a-1000-0"), true)
  assert.deepEqual(atStop.agents[0]!.usageLimit, limit({ state: "asking" }))
})

test("row 3003: unnamed or 'default' account label falls back to the provider display name", t => {
  const previous = registeredProviders()
  t.after(() => { if (previous.length === 0) clearProviderRegistry(); else setProviderRegistry(previous) })
  setProviderRegistry([
    { id: "claude", display_name: "Claude", backends: [], hosts_third_party_models: false },
    { id: "codex", display_name: "Codex", backends: [], hosts_third_party_models: false },
  ])
  assert.equal(usageLimitAccountLabel({ provider: "claude", accountLabel: "default" }), "Claude")
  assert.equal(usageLimitAccountLabel({ provider: "claude", accountLabel: "Default" }), "Claude")
  assert.equal(usageLimitAccountLabel({ provider: "claude", accountLabel: "" }), "Claude")
  assert.equal(usageLimitAccountLabel({ provider: "codex", accountLabel: "default" }), "Codex")
  assert.equal(usageLimitAccountLabel({ provider: "claude", accountLabel: "Work" }), "Work")
  assert.equal(readUsageLimit(stop({ state: "asking" }, { provider: "claude", account_profile: "default", account_label: "default" }))?.accountLabel, "Claude")
  assert.equal(readUsageLimit(stop({ state: "asking" }, { provider: "claude", account_profile: "default", account_label: "" }))?.accountLabel, "Claude")
})

test("row 2979: armed usage-limit stop that goes on by itself is not status 'error'; asking and real failures stay 'error'", () => {
  const snapWithOutcome = (usage_limit_stop: unknown, kind: string, status: string) => readRoomSnapshot(recordedSessionStateReply({
    session: {
      id: "r",
      alias: "Room",
      agents: [{ id: "a", alias: "one", provider: "claude", model: "sonnet", ...(usage_limit_stop ? { usage_limit_stop } : {}) }],
    },
    agent_activity: {
      a: {
        status,
        last_completed_turn: { turn_id: "t1", outcome: { kind, retryable: false, reason: "Usage is over on Work Pro." } },
      },
    },
  }), "r").agents[0]!

  const armed = snapWithOutcome(stop({ state: "armed", at_ms: Date.now() + 60_000 }), "usage_limit", "idle")
  assert.equal(armed.status, "idle", "armed auto-resuming usage-limit agent must not show as error")

  const resuming = snapWithOutcome(stop({ state: "resuming", started_at_ms: Date.now() }), "usage_limit", "idle")
  assert.equal(resuming.status, "working", "resuming usage-limit agent must show as working immediately, never error")

  const asking = snapWithOutcome(stop({ state: "asking" }), "usage_limit", "error")
  assert.equal(asking.status, "error", "asking usage-limit agent keeps attention status so header shows Usage over")

  const realError = snapWithOutcome(stop({ state: "armed", at_ms: Date.now() + 60_000 }), "provider_crashed", "error")
  assert.equal(realError.status, "error", "non-usage-limit failure still shows as error")
})

test("usageLimitWording never emits undefined or an empty name when accountLabel is missing or blank", t => {
  const previous = registeredProviders()
  t.after(() => { if (previous.length === 0) clearProviderRegistry(); else setProviderRegistry(previous) })
  setProviderRegistry([
    { id: "codex", display_name: "Codex", backends: [], hosts_third_party_models: false },
  ])
  const time = (atMs: number) => `<${atMs}>`
  assert.equal(usageLimitWording({ ...limit({ state: "asking" }, 5), accountLabel: "" }, time), "Paused, Codex hit its usage limit, resets <5>")
  assert.equal(usageLimitWording({ ...limit({ state: "asking" }, 5), accountLabel: undefined as unknown as string }, time), "Paused, Codex hit its usage limit, resets <5>")
  assert.equal(usageLimitWording({ ...limit({ state: "asking" }, null), provider: "", accountLabel: "" }, time), "Paused, this provider hit its usage limit")
})
