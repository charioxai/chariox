// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { accountTopAgentsView, accountUsageSummaryLine } from "./usage-consumption-view.js"
import type { AccountUsageSummary } from "./usage-reference.js"

test("accountUsageSummaryLine and accountTopAgentsView format summaries without filter/map allocations", () => {
  const subSummary: AccountUsageSummary = {
    unit_kind: "subscription",
    meter_label: "5h",
    used_percent: 42.5,
    percent_per_hour: 6.2,
    total_tokens: 150_000,
    tokens_per_hour: 25_000,
    rate_window_secs: 3600,
    top_agents: [
      {
        session_id: "s1",
        agent_id: "a1",
        agent_label: "Reviewer",
        session_alias: "Main",
        share_percent: 75,
        window_percent: 32,
        total_tokens: 120_000,
        tokens_per_hour: 20_000,
      },
      {
        session_id: "s2",
        agent_id: "a2",
        agent_label: "Main",
        session_alias: "Main",
        share_percent: 25,
        window_percent: 10.5,
        total_tokens: 30_000,
        tokens_per_hour: 5_000,
      },
    ],
  }
  const creditSummary: AccountUsageSummary = {
    unit_kind: "credit",
    currency: "USD",
    spend_nanodollars: "1250000000",
    spend_nanodollars_per_hour: "250000000",
    total_tokens: 50_000,
    tokens_per_hour: 10_000,
    rate_window_secs: 3600,
    top_agents: [
      {
        session_id: "s1",
        agent_id: "a1",
        agent_label: "Builder",
        share_percent: 100,
        spend_nanodollars: "1250000000",
        total_tokens: 50_000,
        tokens_per_hour: 10_000,
      },
    ],
  }

  const origFilter = Array.prototype.filter
  const origMap = Array.prototype.map
  let allocCalls = 0
  Array.prototype.filter = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origFilter as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.map = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.map
  let subLine: string | null = null
  let creditLine: string | null = null
  let subAgents: ReturnType<typeof accountTopAgentsView> = []
  let creditAgents: ReturnType<typeof accountTopAgentsView> = []
  try {
    subLine = accountUsageSummaryLine(subSummary)
    creditLine = accountUsageSummaryLine(creditSummary)
    subAgents = accountTopAgentsView(subSummary)
    creditAgents = accountTopAgentsView(creditSummary)
  } finally {
    Array.prototype.filter = origFilter
    Array.prototype.map = origMap
  }
  assert.equal(subLine, "42.5% of 5h limit used")
  assert.equal(creditLine, "$1.25 · $0.25/h · 50k tokens · 10k/h")
  assert.equal(subAgents.length, 2)
  assert.equal(subAgents[0]?.label, "Reviewer (Main)")
  assert.equal(subAgents[0]?.detail, "75% · 32% window · 120k tok")
  assert.equal(creditAgents[0]?.detail, "100% · $1.25 · 50k tok")
  assert.equal(allocCalls, 0)
})
