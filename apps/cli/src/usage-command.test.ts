import assert from "node:assert/strict"
import test from "node:test"
import { parseArguments } from "./agent-command-table.js"
import { runUsageRequest } from "./usage-command.js"

test("chariox usage without agent reads provider usage accounts and summaries", async () => {
  const sent: unknown[] = []
  const result = await runUsageRequest(parseArguments("usage", []), async body => {
    sent.push(body)
    return {
      ProviderUsageSnapshot: {
        accounts: [
          {
            account_id: "acct-1",
            provider: "claude",
            profile_id: "work",
            label: "Work",
            auth_state: "authenticated",
            services: [],
            usage: { profile_id: "work", provider: "claude", availability: "available", meters: [], source: "refresh" },
            summary: {
              unit_kind: "subscription",
              meter_id: "session_5h",
              meter_label: "5-hour window",
              used_percent: 24,
              percent_per_hour: 6,
              total_tokens: 45_000,
              tokens_per_hour: 90_000,
              rate_window_secs: 3600,
            },
          },
        ],
      },
    }
  })
  assert.deepEqual(sent, [{ GetProviderUsageSnapshot: {} }])
  assert.equal("accounts" in result && result.accounts[0]?.summary?.percent_per_hour, 6)
})

test("chariox usage self sends string agent target and reads AgentUsageSnapshot", async () => {
  const sentJson: string[] = []
  const result = await runUsageRequest(parseArguments("usage", ["self"]), async body => {
    sentJson.push(JSON.stringify(body))
    if ("GetAgentSettings" in (body as Record<string, unknown>)) {
      return { AgentSettings: { agent: { id: "agent-self", session_id: "room-self", agent_ref: "self-ref", alias: "Self" } } }
    }
    return {
      AgentUsageSnapshot: {
        snapshot: {
          session_id: "room-self",
          agent_id: "agent-self",
          route: { target: "mac", target_kernel_id: "k1" },
          models: [],
        },
      },
    }
  })
  assert.deepEqual(sentJson.map(raw => JSON.parse(raw)), [
    { GetAgentSettings: { agent: "self" } },
    { GetAgentUsageSnapshot: { session_id: "room-self", agent_id: "agent-self" } },
  ])
  assert.equal("agent" in result && result.agent.id, "agent-self")
})

test("chariox usage <agent> resolves agent and reads AgentUsageSnapshot", async () => {
  const sent: unknown[] = []
  const result = await runUsageRequest(parseArguments("usage", ["worker-1", "--session", "room-9"]), async body => {
    sent.push(body)
    if ("GetAgentSettings" in (body as Record<string, unknown>)) {
      return { AgentSettings: { agent: { id: "agent-9", session_id: "room-9", agent_ref: "worker-1", alias: "Worker" } } }
    }
    return {
      AgentUsageSnapshot: {
        snapshot: {
          session_id: "room-9",
          agent_id: "agent-9",
          context: { used_tokens: 12_000, limit_tokens: 200_000 },
          route: { target: "mac", target_kernel_id: "k1" },
          models: [],
          consumption: {
            unit_kind: "credit",
            currency: "USD",
            cost_nanodollars: "150000000",
            cost_nanodollars_per_hour: "300000000",
            total_tokens: 25_000,
            tokens_per_hour: 50_000,
            rate_window_secs: 3600,
          },
        },
      },
    }
  })
  assert.deepEqual(sent, [
    { GetAgentSettings: { session_id: "room-9", agent: "worker-1" } },
    { GetAgentUsageSnapshot: { session_id: "room-9", agent_id: "agent-9" } },
  ])
  assert.equal("usage" in result && result.usage.consumption?.cost_nanodollars, "150000000")
})
