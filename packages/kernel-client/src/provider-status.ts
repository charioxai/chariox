import {
  ACTIVE_STATUS_FALLBACK,
  getProviderActivityLabel,
  isProviderIdleStatus,
  normalizeProviderActivityLabel,
  shouldRenderProviderStatus,
  toProviderPresentParticiplePhrase,
} from "@chariox/tool-display"

export {
  ACTIVE_STATUS_FALLBACK,
  getProviderActivityLabel,
  isProviderIdleStatus,
  normalizeProviderActivityLabel,
  shouldRenderProviderStatus,
  toProviderPresentParticiplePhrase,
}

const TOOL_ACTIVITY_LABELS: Record<string, string> = {
  apply_patch: "patching",
  read: "reading",
}

export function getToolActivityLabel(tool?: string | null): string | null {
  const normalized = normalizeProviderActivityLabel(tool)
  if (!normalized) {
    return null
  }
  return Object.hasOwn(TOOL_ACTIVITY_LABELS, normalized)
    ? TOOL_ACTIVITY_LABELS[normalized]!
    : toProviderPresentParticiplePhrase(normalized)
}

export function chooseVisibleActivityLabel(
  providerActivity: string | null,
  activeToolActivity: string | null,
): string | null {
  return activeToolActivity ?? providerActivity
}

export function deriveVisibleActivityLabel(options: {
  readonly providerActivityLabel: string | null
  readonly activeToolLabels: Iterable<string>
}): string | null {
  const latestActiveToolLabel = Array.from(options.activeToolLabels ?? []).at(-1) ?? null
  return chooseVisibleActivityLabel(options.providerActivityLabel, latestActiveToolLabel)
}
