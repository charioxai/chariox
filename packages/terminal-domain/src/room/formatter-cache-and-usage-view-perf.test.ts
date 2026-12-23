// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { exactDateTime } from "../clock-time.js"
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { agentContextView, providerUsageView, type NamedUsageAccount } from "../usage-view.js"
import { usageLimitWording, type RoomUsageLimit } from "./usage-limit-stop.js"
import { waitReasonText, type RoomLiveness } from "./wait-reason.js"

test("waitReasonText caches Intl.DateTimeFormat per timeZone", () => {
  const OriginalDTF = Intl.DateTimeFormat
  let constructed = 0
  const SpyDTF = function (this: unknown, ...args: ConstructorParameters<typeof Intl.DateTimeFormat>) {
    constructed += 1
    return new OriginalDTF(...args)
  } as unknown as typeof Intl.DateTimeFormat
  SpyDTF.supportedLocalesOf = OriginalDTF.supportedLocalesOf
  Intl.DateTimeFormat = SpyDTF

  const dueAtMs = Date.UTC(2026, 10, 24, 16, 30, 0)
  const liveness: RoomLiveness = {
    stalled: false,
    events: [{ kind: "timer", label: "timer check", sinceMs: dueAtMs - 60_000, dueAtMs }],
  }
  try {
    let utcText = ""
    let nyText = ""
    for (let i = 0; i < 20; i += 1) {
      utcText = waitReasonText(liveness, dueAtMs - 10_000, { timeZone: "UTC" }) ?? ""
      nyText = waitReasonText(liveness, dueAtMs - 10_000, { timeZone: "America/New_York" }) ?? ""
    }
    assert.equal(utcText, "Waiting on: timer 'check' (due 16:30)")
    assert.equal(nyText, "Waiting on: timer 'check' (due 11:30)")
    assert.ok(constructed <= 2, `expected <= 2 cached Intl.DateTimeFormat instances, got ${constructed}`)
  } finally {
    Intl.DateTimeFormat = OriginalDTF
  }
})


test("usageLimitWording avoids Date.prototype.toLocaleString per call", () => {
  const realToLocaleString = Date.prototype.toLocaleString
  let localeCalls = 0
  Date.prototype.toLocaleString = function (...args: Parameters<Date["toLocaleString"]>) {
    localeCalls += 1
    return realToLocaleString.apply(this, args)
  }
  const limit: RoomUsageLimit = {
    provider: "claude",
    accountProfile: "default",
    accountLabel: "Default",
    resumesAtMs: null,
    decision: { state: "armed", atMs: Date.UTC(2026, 10, 24, 16, 0, 0) },
  }
  try {
    let wording = ""
    for (let i = 0; i < 20; i += 1) wording = usageLimitWording(limit)
    assert.equal(wording, "Paused, resets Nov 24 16:00 UTC")
    assert.equal(localeCalls, 0, `expected 0 Date.prototype.toLocaleString calls, got ${localeCalls}`)
  } finally {
    Date.prototype.toLocaleString = realToLocaleString
  }
})

test("providerUsageView and agentContextView reuse cached Intl formatters and preserve exact formatting", () => {
  const realDateLocale = Date.prototype.toLocaleString
  const realNumLocale = Number.prototype.toLocaleString
  let dateLocaleCalls = 0
  let numLocaleCalls = 0
  const resetsAt = Date.UTC(2026, 10, 24, 16, 0, 0)
  const observedAt = Date.UTC(2026, 10, 24, 15, 30, 0)
  const expectedResets = exactDateTime(resetsAt)
  const expectedObserved = exactDateTime(observedAt)
  const expectedTokens = `${(123_456).toLocaleString()} / ${(200_000).toLocaleString()} tokens`

  Date.prototype.toLocaleString = function (...args: Parameters<Date["toLocaleString"]>) {
    dateLocaleCalls += 1
    return realDateLocale.apply(this, args)
  }
  Number.prototype.toLocaleString = function (...args: Parameters<Number["toLocaleString"]>) {
    numLocaleCalls += 1
    return realNumLocale.apply(this, args)
  }

  const accounts: NamedUsageAccount[] = [
    {
      kernelId: "k-1" as KernelId,
      kernelName: "workstation",
      provider: "claude",
      account_id: "acct-1",
      profile_id: "prof-1",
      label: "Work",
      auth_state: "authenticated",
      services: [{ id: "claude", label: "Claude", auth_state: "authenticated" }],
      usage: {
        availability: "available",
        observed_at_ms: observedAt,
        meters: [{
          meter_id: "5h",
          label: "5-hour",
          kind: "rolling_limit",
          window_duration_minutes: 300,
          used_percent: 42,
          observed_at_ms: observedAt,
          resets_at_ms: resetsAt,
        }],
      },
    } as unknown as NamedUsageAccount,
  ]

  try {
    const providers = providerUsageView(accounts)
    const context = agentContextView({ used_tokens: 123_456, limit_tokens: 200_000 })
    assert.equal(providers[0]?.accounts[0]?.meters[0]?.title, `Resets ${expectedResets} · Observed ${expectedObserved}`)
    assert.equal(context?.title, expectedTokens)
    assert.equal(dateLocaleCalls, 0, `expected 0 Date.prototype.toLocaleString calls, got ${dateLocaleCalls}`)
    assert.equal(numLocaleCalls, 0, `expected 0 Number.prototype.toLocaleString calls, got ${numLocaleCalls}`)
  } finally {
    Date.prototype.toLocaleString = realDateLocale
    Number.prototype.toLocaleString = realNumLocale
  }
})
