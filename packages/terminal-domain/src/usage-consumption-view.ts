// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Presentation formatters for per-agent and per-account consumption summaries (loaded by lazy usage views).
import { exactDateTime } from "./clock-time.js"
import { isAccountUsageStale, type AccountUsageFreshness, type AccountUsageSummary, type AgentConsumptionSummary } from "./usage-reference.js"
import { usageAge } from "./usage-view.js"

export interface AccountUsageReadingView {
  readonly summaryText: string
  readonly ageText: string | null
  readonly stale: boolean
  readonly title: string | undefined
}

export interface AgentConsumptionView {
  readonly unitKind: "subscription" | "credit"
  readonly totalText: string | null
  readonly rateText: string | null
  readonly tokensText: string
  readonly tokensRateText: string
  readonly unitLabel: string
}
export interface AccountTopAgentView {
  readonly key: string
  readonly label: string
  readonly detail: string
  readonly sharePercent: number
  readonly windowPercent: number | null
}

const trailingDotZero = /\.0$/
const unsignedIntPattern = /^(0|[1-9][0-9]*)$/
const currencySymbols: Readonly<Record<string, string>> = { USD: "$", EUR: "€", GBP: "£" }

export function formatCompactTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens < 0) return "0"
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(tokens >= 10_000_000 ? 0 : 1).replace(trailingDotZero, "")}M`
  if (tokens >= 1_000) return `${(tokens / 1_000).toFixed(tokens >= 100_000 ? 0 : 1).replace(trailingDotZero, "")}k`
  return String(Math.round(tokens))
}
const currencyPrefix = (currency?: string) => {
  const code = currency?.toUpperCase() ?? "USD"
  return currencySymbols[code] ?? `${code} `
}
export function formatCurrencyNanodollars(nanodollars: string | undefined, currency?: string): string | null {
  if (!nanodollars || !unsignedIntPattern.test(nanodollars)) return null
  const amount = Number(BigInt(nanodollars)) / 1_000_000_000
  if (!Number.isFinite(amount)) return null
  const decimals = amount > 0 && amount < 0.01 ? 4 : 2
  return `${currencyPrefix(currency)}${amount.toFixed(decimals)}`
}
const fmtPct = (value: number) => `${Number(value.toFixed(2))}%`
export function agentConsumptionView(consumption: AgentConsumptionSummary | undefined): AgentConsumptionView | null {
  if (!consumption) return null
  const tokensText = `${formatCompactTokens(consumption.total_tokens)} tokens`
  const tokensRateText = `${formatCompactTokens(consumption.tokens_per_hour)} tokens/h`
  if (consumption.unit_kind === "subscription") {
    return {
      unitKind: "subscription",
      unitLabel: consumption.meter_label ?? "Window",
      totalText: typeof consumption.window_percent === "number" ? fmtPct(consumption.window_percent) : null,
      rateText: typeof consumption.window_percent_per_hour === "number" ? `${fmtPct(consumption.window_percent_per_hour)}/h` : null,
      tokensText,
      tokensRateText,
    }
  }
  const total = formatCurrencyNanodollars(consumption.cost_nanodollars, consumption.currency)
  const rate = formatCurrencyNanodollars(consumption.cost_nanodollars_per_hour, consumption.currency)
  return {
    unitKind: "credit",
    unitLabel: consumption.currency ?? "USD",
    totalText: total,
    rateText: rate ? `${rate}/h` : null,
    tokensText,
    tokensRateText,
  }
}
function appendDotPart(line: string, part: string | null): string {
  if (part === null) return line
  return line === "" ? part : `${line} · ${part}`
}

function formatSubscriptionMeterUsage(usedPercent: number, meterLabel?: string): string {
  const pct = fmtPct(usedPercent)
  const raw = meterLabel?.trim()
  if (!raw) return `${pct} of limit used`
  const openCodeGo = raw.match(/^OpenCode Go\s+(.+)$/i)
  if (openCodeGo) {
    const window = openCodeGo[1]!.replace(/\s+(?:window|limit)$/i, "").trim()
    return `OpenCode Go: ${pct} of ${window} limit used`
  }
  const window = raw.replace(/\s+(?:window|limit)$/i, "").trim()
  return window ? `${pct} of ${window} limit used` : `${pct} of limit used`
}

export function accountUsageSummaryLine(summary: AccountUsageSummary | undefined): string | null {
  if (!summary) return null
  let line = ""
  if (summary.unit_kind === "subscription") {
    if (typeof summary.used_percent === "number") line = formatSubscriptionMeterUsage(summary.used_percent, summary.meter_label)
    return line === "" ? null : line
  }
  const total = formatCurrencyNanodollars(summary.spend_nanodollars, summary.currency)
  const rate = formatCurrencyNanodollars(summary.spend_nanodollars_per_hour, summary.currency)
  line = appendDotPart(line, total)
  line = appendDotPart(line, rate ? `${rate}/h` : null)
  if (summary.total_tokens > 0) {
    line = appendDotPart(line, `${formatCompactTokens(summary.total_tokens)} tokens · ${formatCompactTokens(summary.tokens_per_hour)}/h`)
  }
  return line === "" ? null : line
}
export function accountUsageReadingView(summary: AccountUsageSummary | undefined, freshness: AccountUsageFreshness | undefined, nowMs: number): AccountUsageReadingView | null {
  const summaryText = accountUsageSummaryLine(summary)
  if (!summaryText) return null
  const ageText = freshness && freshness.observedAtMs !== null ? usageAge(freshness.observedAtMs, nowMs) : null
  const stale = isAccountUsageStale(freshness, nowMs)
  const titleParts = [
    freshness?.observedAtMs != null ? `Observed ${exactDateTime(freshness.observedAtMs)}` : "",
    freshness?.resetsAtMs != null ? `Resets ${exactDateTime(freshness.resetsAtMs)}` : "",
    stale ? "Stale reading" : "",
  ].filter(Boolean)
  return { summaryText, ageText, stale, title: titleParts.length ? titleParts.join(" · ") : undefined }
}
export function accountTopAgentsView(summary: AccountUsageSummary | undefined): readonly AccountTopAgentView[] {
  if (!summary) return []
  const topAgents = summary.top_agents
  if (!topAgents?.length) return []
  const isSub = summary.unit_kind === "subscription"
  const rows: AccountTopAgentView[] = new Array(topAgents.length)
  for (let i = 0; i < topAgents.length; i++) {
    const entry = topAgents[i]!
    const agent = entry.agent_label?.trim()
    const room = entry.session_alias?.trim()
    const deletedFallback = entry.is_assistant ? "Deleted assistant" : "Deleted agent"
    const label = agent && room && agent !== room ? `${agent} (${room})` : (agent || room || deletedFallback)
    let detail = fmtPct(entry.share_percent)
    if (isSub) {
      if (typeof entry.window_percent === "number") detail = `${detail} · ${fmtPct(entry.window_percent)} window`
    } else {
      const spend = formatCurrencyNanodollars(entry.spend_nanodollars, summary.currency)
      if (spend !== null) detail = `${detail} · ${spend}`
    }
    if (entry.total_tokens > 0) detail = `${detail} · ${formatCompactTokens(entry.total_tokens)} tok`
    rows[i] = {
      key: `${entry.session_id}:${entry.agent_id}`,
      label,
      detail,
      sharePercent: entry.share_percent,
      windowPercent: typeof entry.window_percent === "number" ? entry.window_percent : null,
    }
  }
  return rows
}
