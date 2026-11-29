// Provider-reported counters; monetary estimates belong to the connected service.
import type { SessionUsageReport, ProviderUsageTotals } from "./kernel-types-provider.js"
function line(name: string, t: ProviderUsageTotals): string {
  const n = (v: number | null) => v === null ? "unavailable" : String(v)
  return `${name}: ${t.turns} turns; input ${n(t.usage.input_tokens)}; cached ${n(t.usage.cached_input_tokens)}; output ${n(t.usage.output_tokens)}; reasoning ${n(t.usage.reasoning_tokens)}; ${t.unavailable_turns} unavailable turns`
}
export function formatSessionUsage(report: SessionUsageReport): string {
  return ["Usage (provider-reported counters)", line("Session", report.total),
    ...Object.entries(report.agents).map(([id, t]) => line(`Agent ${id}`, t)),
    ...Object.entries(report.delegation_trees).map(([id, t]) => line(`Tree ${id}`, t))].join("\n")
}
