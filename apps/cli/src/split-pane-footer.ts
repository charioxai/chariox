import type { SessionStatusBadgeTone } from "@chariox/kernel-client/session-runtime-status"
import {
  formatPromptMetaParts,
  type PromptMetaPart,
  type PromptMetaTone,
} from "@chariox/kernel-client/prompt-meta"

export type StatusBadgeTone = SessionStatusBadgeTone

export type SplitPaneFooterAgent = {
  id: string
  agent_ref: string
  role?: "standard" | "meta" | string
  meta_mode?: { activated_at_ms?: number; task_id?: string | null } | null
  alias: string | null
  parent_agent_id?: { started_by?: string } | null
  provider: string
  account_profile?: string | null
  model: string | null
  effort?: string | null
  substitutes?: Array<{ provider: string; model: string; variant?: string | null; kernel_id?: string | null; worktree_id?: string | null }>
  execution_mode?: "build" | "plan" | null
  permission_level?: "required" | "yolo" | null
  location_label?: string | null
}

export type SplitPaneFooterActiveRun = {
  agentInstanceId: string | null
  provider?: string | null
  accountProfile?: string | null
  model: string | null
  variant: string | null
}

export type SplitPaneFooterOverride = {
  provider?: string | null
  accountProfile?: string | null
  accountLabel?: string | null
  model?: string | null
  variant?: string | null
}

export type SplitPaneFooterPart = PromptMetaPart | {
  kind: "agent"
  text: string
  tone: PromptMetaTone
} | {
  kind: "account" | "mode" | "permission" | "location" | "role" | "substitute"
  text: string
  tone: PromptMetaTone
}

export function reflectedDistance(index: number, length: number, frame: number): number {
  if (!Number.isFinite(length) || length <= 1 || !Number.isFinite(index) || !Number.isFinite(frame)) {
    return 0
  }

  const span = length - 1
  const cycle = span * 2
  const position = ((Math.trunc(frame) % cycle) + cycle) % cycle
  const highlight = position <= span ? position : cycle - position
  return Math.abs(index - highlight)
}

export function formatSplitPaneFooter(
  agent: SplitPaneFooterAgent | null,
  activeRun?: SplitPaneFooterActiveRun | null,
  fallbackModel?: string | null,
  override?: SplitPaneFooterOverride,
) {
  return formatSplitPaneFooterParts(agent, activeRun, fallbackModel, override)
    .map((part) => part.text)
    .join(" • ")
}

export function formatSplitPaneFooterParts(
  agent: SplitPaneFooterAgent | null,
  activeRun?: SplitPaneFooterActiveRun | null,
  fallbackModel?: string | null,
  override?: SplitPaneFooterOverride,
): SplitPaneFooterPart[] {
  if (!agent) {
    return []
  }

  const aliasLabel = agent.alias?.trim() || "agent"
  const idleOverride = activeRun ? undefined : override
  const provider = nonBlank(activeRun?.provider)
    ?? nonBlank(idleOverride?.provider)
    ?? nonBlank(agent.provider)
    ?? null
  const model = nonBlank(activeRun?.model)
    ?? nonBlank(idleOverride?.model)
    ?? nonBlank(agent.model)
    ?? nonBlank(fallbackModel)
    ?? "default"
  const variant = nonBlank(activeRun?.variant)
    ?? nonBlank(idleOverride?.variant)
    ?? nonBlank(agent.effort)
    ?? ""
  const accountLabel = nonBlank(override?.accountLabel)
  const runtimeLocationPart = footerLocationPart(agent.location_label)
  const substitutePart = footerSubstitutePart(agent)
  const mode = nonBlank(agent.execution_mode)
  const permission = nonBlank(agent.permission_level)
  return compactParts([
    {
      kind: "agent",
      text: agent.parent_agent_id?.started_by
        ? `${aliasLabel} · Started by ${agent.parent_agent_id.started_by}`
        : aliasLabel,
      tone: toneForAgent(aliasLabel),
    },
    agent.meta_mode ? { kind: "role" as const, text: "Meta mode", tone: "accent" as const } : null,
    runtimeLocationPart,
    ...withAccountPart(formatPromptMetaParts(provider, model, variant), accountLabel),
    mode ? { kind: "mode" as const, text: mode, tone: "info" as const } : null,
    permission ? { kind: "permission" as const, text: permission, tone: permission === "required" ? "warning" as const : "success" as const } : null,
    substitutePart,
  ])
}

function withAccountPart(parts: PromptMetaPart[], accountLabel: string | null): Array<PromptMetaPart | SplitPaneFooterPart | null> {
  if (!accountLabel) return parts
  return [
    parts[0] ?? null,
    { kind: "account", text: accountLabel, tone: "text" },
    ...parts.slice(1),
  ]
}

function footerLocationPart(locationLabel: string | null | undefined): SplitPaneFooterPart | null {
  const location = nonBlank(locationLabel)
  if (!location) {
    return null
  }
  if (location.toLowerCase().startsWith("slice")) {
    return { kind: "location", text: "view slice", tone: "accent" }
  }
  return { kind: "location", text: location, tone: "accent" }
}

function footerSubstitutePart(agent: SplitPaneFooterAgent): SplitPaneFooterPart | null {
  const substitutes = Array.isArray(agent.substitutes) ? agent.substitutes : []
  if (substitutes.length === 0) {
    return null
  }
  return {
    kind: "substitute",
    text: `${substitutes.length} sub${substitutes.length === 1 ? "" : "s"}`,
    tone: "text",
  }
}

function compactParts(parts: readonly (SplitPaneFooterPart | null | undefined)[]): SplitPaneFooterPart[] {
  return parts.filter((part): part is SplitPaneFooterPart => Boolean(part?.text.trim()))
}

function nonBlank(value: string | null | undefined): string | null {
  const trimmed = value?.trim()
  return trimmed ? trimmed : null
}

function toneForAgent(value: string): PromptMetaTone {
  const normalized = value.trim().toLowerCase()
  if (!normalized) {
    return "text"
  }
  const tones: PromptMetaTone[] = ["primary", "secondary", "accent", "warning", "success", "info"]
  let hash = 0
  for (let index = 0; index < normalized.length; index += 1) {
    hash = (hash * 31 + normalized.charCodeAt(index)) >>> 0
  }
  return tones[hash % tones.length] ?? "text"
}
