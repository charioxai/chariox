// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Per-agent consumption & burn-rate aggregation, formatting, and sorting for the expanded Agents panel (Row 535).
// Loaded strictly with the lazy agents-panel chunk so cold Room initial bundle stays untouched.
import {
  type AccountUsageSummary, type UsageUnitKind,
} from "@chariox/terminal-domain"
import { formatCompactTokens, formatCurrencyNanodollars } from "@chariox/terminal-domain/dist/usage-consumption-view.js"

export interface AgentListUsage {
  readonly unitKind: UsageUnitKind
  readonly currency?: string
  readonly spendNanodollars?: string
  readonly windowPercent?: number
  readonly totalTokens: number
  readonly tokensPerHour: number
  readonly sharePercent: number
}

export interface AgentListUsageView {
  readonly totalText: string
  readonly burnText: string | null
}

const fmtPct = (value: number) => `${Number(value.toFixed(2))}%`

/** Aggregates per-agent usage keyed by `personAgentKey` (`${kernelId}/${session_id}/${agent_id}`) from `accountSummaries` (`${kernelId}:${provider}:${profile_id}`). */
export function agentUsageFromAccountSummaries(accountSummaries: Readonly<Record<string, AccountUsageSummary>> | undefined): Readonly<Record<string, AgentListUsage>> {
  if (!accountSummaries) return {}
  const byAgent: Record<string, AgentListUsage> = {}
  for (const [accountKey, summary] of Object.entries(accountSummaries)) {
    const colon = accountKey.indexOf(":")
    if (colon <= 0 || !summary.top_agents?.length) continue
    const kernelId = accountKey.slice(0, colon)
    for (const entry of summary.top_agents) {
      const key = `${kernelId}/${entry.session_id}/${entry.agent_id}`
      const prev = byAgent[key]
      const nextSpend = entry.spend_nanodollars && /^(0|[1-9][0-9]*)$/.test(entry.spend_nanodollars) ? entry.spend_nanodollars : undefined
      const currency = prev?.currency ?? summary.currency
      const mergedSpend = prev?.spendNanodollars && nextSpend && prev.currency === summary.currency
        ? (BigInt(prev.spendNanodollars) + BigInt(nextSpend)).toString()
        : prev?.spendNanodollars ?? nextSpend
      byAgent[key] = {
        unitKind: prev?.unitKind ?? summary.unit_kind,
        ...(currency ? { currency } : {}),
        ...(mergedSpend !== undefined ? { spendNanodollars: mergedSpend } : {}),
        ...(typeof prev?.windowPercent === "number" || typeof entry.window_percent === "number" ? { windowPercent: Math.max(prev?.windowPercent ?? 0, entry.window_percent ?? 0) } : {}),
        totalTokens: (prev?.totalTokens ?? 0) + entry.total_tokens,
        tokensPerHour: (prev?.tokensPerHour ?? 0) + entry.tokens_per_hour,
        sharePercent: Math.max(prev?.sharePercent ?? 0, entry.share_percent),
      }
    }
  }
  return byAgent
}

export function agentListUsageView(usage: AgentListUsage | undefined): AgentListUsageView | null {
  if (!usage) return null
  const totalText = usage.unitKind === "credit"
    ? formatCurrencyNanodollars(usage.spendNanodollars, usage.currency) ?? `${formatCompactTokens(usage.totalTokens)} tok`
    : typeof usage.windowPercent === "number"
      ? fmtPct(usage.windowPercent)
      : `${formatCompactTokens(usage.totalTokens)} tok`
  const burnText = usage.tokensPerHour > 0 ? `${formatCompactTokens(usage.tokensPerHour)}/h` : null
  return { totalText, burnText }
}

/**
 * Ascending comparator for the shared DataTable Usage column: ranks priced spend above subscription window share above
 * raw tokens (so descending puts top dollar spend / top window share first), breaking ties by burn rate.
 */
const shownUsageRank = (entry: AgentListUsage): readonly [number, bigint] =>
  entry.unitKind === "credit" && entry.spendNanodollars !== undefined ? [2, BigInt(entry.spendNanodollars)]
    : entry.unitKind !== "credit" && typeof entry.windowPercent === "number" ? [1, BigInt(Math.round(entry.windowPercent * 100))]
      : [0, BigInt(Math.round(entry.totalTokens))]

export function compareAgentUsageAscending(a: AgentListUsage | undefined, b: AgentListUsage | undefined): number {
  if (!a || !b) return 0
  const [rankA, valueA] = shownUsageRank(a), [rankB, valueB] = shownUsageRank(b)
  if (rankA !== rankB) return rankA - rankB
  if (valueA !== valueB) return valueA < valueB ? -1 : 1
  return a.tokensPerHour - b.tokensPerHour
}
