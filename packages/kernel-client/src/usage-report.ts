// Provider-reported counters; monetary estimates belong to the connected service.
import type { SessionUsageReport, ProviderUsageTotals } from "./kernel-types-provider.js"
function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function nonNegativeCount(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? Math.trunc(value) : 0
}

function line(name: string, t: ProviderUsageTotals | null | undefined): string {
  const n = (v: unknown) => typeof v === "number" && Number.isFinite(v) && v >= 0 ? String(v) : "unavailable"
  const usage = isPlainRecord(t?.usage) ? t.usage : null
  return `${name}: ${nonNegativeCount(t?.turns)} turns; input ${n(usage?.input_tokens)}; cached ${n(usage?.cached_input_tokens)}; output ${n(usage?.output_tokens)}; reasoning ${n(usage?.reasoning_tokens)}; ${nonNegativeCount(t?.unavailable_turns)} unavailable turns`
}

export function formatSessionUsage(report: SessionUsageReport): string {
  const agents = isPlainRecord(report?.agents) ? Object.entries(report.agents) : []
  const trees = isPlainRecord(report?.delegation_trees) ? Object.entries(report.delegation_trees) : []
  return ["Usage (provider-reported counters)", line("Session", report?.total),
    ...agents.map(([id, t]) => line(`Agent ${id}`, t as ProviderUsageTotals)),
    ...trees.map(([id, t]) => line(`Tree ${id}`, t as ProviderUsageTotals))].join("\n")
}
