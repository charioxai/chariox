// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer action and formatting for person-set usage notification rules (row 537).
// Loaded on demand from lazy menus so cold load pays zero bytes.
import type {
  KernelId,
  Navigator,
  SetUsageAlertInput,
  UsageAlertRule,
} from "@chariox/terminal-domain"

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function nonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0
}

function validUsageAlert(value: unknown): value is UsageAlertRule {
  if (!isRecord(value)) return false
  const target = isRecord(value.target) ? value.target : null
  if (!target) return false
  if (typeof value.threshold !== "number" || !Number.isFinite(value.threshold) || value.threshold <= 0) return false
  if (value.unit !== "percent_per_hour" && value.unit !== "usd_per_hour" && value.unit !== "window_percent" && value.unit !== "spend_usd") return false
  return target.kind === "agent"
    ? nonEmptyString(target.session_id) && nonEmptyString(target.agent_id)
    : target.kind === "account" && nonEmptyString(target.provider) && nonEmptyString(target.profile_id)
}

export async function sendUsageAlert(
  navigator: Navigator,
  kernelId: KernelId,
  input: SetUsageAlertInput,
): Promise<UsageAlertRule | null> {
  const response = await navigator.requestKernel(kernelId, {
    SetUsageAlert: { target: input.target, unit: input.unit, threshold: input.threshold },
  }) as Record<string, unknown>
  const updated = isRecord(response?.UsageAlertUpdated) ? response.UsageAlertUpdated : null
  if (!updated) throw new Error("Could not confirm the usage notification.")
  if (updated.rule === null || updated.rule === undefined) return null
  if (!validUsageAlert(updated.rule)) throw new Error("Received an invalid usage notification rule.")
  return updated.rule
}

export function usageAlertLabel(alert: UsageAlertRule | undefined): string | null {
  if (!alert || !Number.isFinite(alert.threshold) || alert.threshold <= 0) return null
  const fmtPct = (v: number) => `${Number.isInteger(Math.round(v * 10) / 10) ? Math.round(v) : (Math.round(v * 10) / 10).toFixed(1)}%`
  const fmtUsd = (v: number) => `$${v.toFixed(v > 0 && v < 0.01 ? 4 : 2)}`
  switch (alert.unit) {
    case "percent_per_hour": return `Notify above ${fmtPct(alert.threshold)}/h`
    case "window_percent": return `Notify above ${fmtPct(alert.threshold)}`
    case "usd_per_hour": return `Notify above ${fmtUsd(alert.threshold)}/h`
    case "spend_usd": return `Notify above ${fmtUsd(alert.threshold)}`
  }
}
