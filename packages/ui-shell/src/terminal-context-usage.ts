// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ProviderCatalog } from "@chariox/kernel-transport/runtime-types"

type TerminalContextUsage = {
  usedTokens: number
  contextWindow: number
  tokensLeft: number
}

type TerminalContextMeterState = {
  readonly label: string
  readonly percent: number
  readonly tone: "unknown" | "ready" | "warning" | "critical"
}

export function terminalContextMeterState(
  providerRun: Record<string, unknown> | null,
  providerCatalog: ProviderCatalog | null,
): TerminalContextMeterState {
  const usage = terminalContextUsageFromProviderRun(providerRun, providerCatalog)
  if (!usage) {
    return { label: "tokens unavailable", percent: 0, tone: "unknown" }
  }
  const percent = Math.max(0, Math.min(100, Math.round((usage.usedTokens / usage.contextWindow) * 100)))
  return {
    label: formatContextMeterLabel(usage),
    percent,
    tone: percent >= 90 ? "critical" : percent >= 75 ? "warning" : "ready",
  }
}

export function terminalContextUsageFromProviderRun(
  providerRun: Record<string, unknown> | null,
  providerCatalog: ProviderCatalog | null,
): TerminalContextUsage | null {
  if (!providerRun) {
    return null
  }
  const usage = providerRun.usage && typeof providerRun.usage === "object"
    ? providerRun.usage as Record<string, unknown>
    : null
  const contextWindow = positiveNumber(readNumberField(usage, "context_window"))
    ?? resolveProviderContextWindow(providerRun, providerCatalog)
  if (isCodexProviderRun(providerRun)) {
    return normalizeCodexTerminalContextUsage(usage, contextWindow)
  }
  const contextTokens = positiveNumber(readNumberField(usage, "context_tokens"))
  return normalizeTerminalContextUsage(contextTokens, contextWindow)
}

export function normalizeTerminalContextUsage(contextTokens: number | null, contextWindow: number | null): TerminalContextUsage | null {
  if (contextTokens == null || contextWindow == null || contextTokens < 0 || contextWindow <= 0) {
    return null
  }
  if (contextTokens > contextWindow) {
    return null
  }
  return {
    usedTokens: contextTokens,
    contextWindow,
    tokensLeft: contextWindow - contextTokens,
  }
}

export function normalizeCodexTerminalContextUsage(usage: unknown, contextWindowFallback: number | null): TerminalContextUsage | null {
  const contextTokens = firstNonNegativeNumber(
    readNumberPath(usage, ["context_tokens"]),
    readNumberPath(usage, ["contextTokens"]),
    readNumberPath(usage, ["last_tokens"]),
    readNumberPath(usage, ["lastTokens"]),
    readNumberPath(usage, ["last", "total_tokens"]),
    readNumberPath(usage, ["last", "totalTokens"]),
  )
  const contextWindow = firstPositiveNumber(
    readNumberPath(usage, ["context_window"]),
    readNumberPath(usage, ["contextWindow"]),
    readNumberPath(usage, ["model_context_window"]),
    readNumberPath(usage, ["modelContextWindow"]),
    contextWindowFallback,
  )
  return normalizeTerminalContextUsage(contextTokens, contextWindow)
}

function firstNonNegativeNumber(...values: Array<number | null>): number | null {
  return values.find((value): value is number => value != null && Number.isFinite(value) && value >= 0) ?? null
}

function firstPositiveNumber(...values: Array<number | null>): number | null {
  return values.find((value): value is number => value != null && Number.isFinite(value) && value > 0) ?? null
}

function readNumberPath(value: unknown, path: readonly string[]): number | null {
  let current = value
  for (const segment of path) {
    if (!current || typeof current !== "object" || Array.isArray(current)) {
      return null
    }
    current = (current as Record<string, unknown>)[segment]
  }
  return typeof current === "number" && Number.isFinite(current) ? current : null
}

function isCodexProviderRun(run: Record<string, unknown>): boolean {
  return readStringField(run, "provider") === "codex" || readStringField(run, "adapter_key") === "codex"
}

function resolveProviderContextWindow(
  run: Record<string, unknown>,
  catalog: ProviderCatalog | null,
): number | null {
  const provider = readStringField(run, "provider") ?? readStringField(run, "adapter_key")
  const model = readStringField(run, "model")
  if (!provider || !model) {
    return null
  }
  const items = Array.isArray(catalog?.all) ? catalog.all : []
  const parsedModel = parseProviderQualifiedModel(model)
  const providerId = parsedModel.providerId ?? provider
  const modelId = parsedModel.modelId
  for (const item of items) {
    if (!item || typeof item !== "object") {
      continue
    }
    if (readStringField(item, "id") !== providerId) {
      continue
    }
    const models = (item as Record<string, unknown>).models
    if (!models || typeof models !== "object") {
      return null
    }
    const modelRecord = (models as Record<string, unknown>)[modelId]
    const limit = modelRecord && typeof modelRecord === "object"
      ? (modelRecord as Record<string, unknown>).limit
      : null
    return positiveNumber(readNumberField(limit, "context"))
  }
  return null
}

function parseProviderQualifiedModel(model: string): { providerId: string | null; modelId: string } {
  const parts = model.split("/").filter(Boolean)
  if (parts.length >= 2) {
    return {
      providerId: parts[parts.length - 2] ?? null,
      modelId: parts[parts.length - 1] ?? model,
    }
  }
  return { providerId: null, modelId: model }
}

function formatContextMeterLabel(usage: { usedTokens: number; tokensLeft: number }): string {
  return `${formatTokenCount(usage.usedTokens)} used - ${formatTokenCount(usage.tokensLeft)} left`
}

function formatTokenCount(value: number): string {
  if (value >= 1_000_000) {
    return `${formatCompactNumber(value / 1_000_000)}M`
  }
  if (value >= 1_000) {
    return `${formatCompactNumber(value / 1_000)}K`
  }
  return String(Math.round(value))
}

function formatCompactNumber(value: number): string {
  return value >= 10 ? String(Math.round(value)) : value.toFixed(1).replace(/\.0$/, "")
}

function positiveNumber(value: number | null): number | null {
  return value != null && Number.isFinite(value) && value > 0 ? value : null
}

function readNumberField(value: unknown, field: string): number | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null
  }
  const raw = (value as Record<string, unknown>)[field]
  return typeof raw === "number" && Number.isFinite(raw) ? raw : null
}

function readStringField(value: unknown, field: string): string | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null
  }
  const raw = (value as Record<string, unknown>)[field]
  return typeof raw === "string" && raw.trim().length > 0 ? raw : null
}
