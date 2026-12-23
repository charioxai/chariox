// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Chariox-owned Agent Pane layout state for an App window:
// always rendered outside the opaque srcdoc iframe, respecting manifest defaults (ui.agentPanel / ui.agentPane)
// while ensuring user toggles, preset changes, and resize bounds (120..1200 CSS px) always win.
import { coded } from "../../user-app-views/native-app-view.js"

export const AGENT_PANE_MIN_SIZE = 120
export const AGENT_PANE_MAX_SIZE = 1200
export const AGENT_PANE_DEFAULT_DOCK_SIZE = 360
export const AGENT_PANE_DEFAULT_BOTTOM_SIZE = 240
export const AGENT_PANE_DEFAULT_DRAWER_SIZE = 380

export type AppAgentPanePlacement = "right" | "left" | "bottom" | "floating" | "inline-prompt" | "hidden"
export type AppAgentPanePreset = "transcript" | "drawer" | "prompt" | "hidden"

export interface AppAgentPaneConfig {
  readonly placement: AppAgentPanePlacement
  readonly preset: AppAgentPanePreset
  readonly size: number
  readonly drawerOpen: boolean
}

export interface AppAgentPaneState extends AppAgentPaneConfig {
  readonly userOverridden: boolean
  readonly usesDefaultDock?: boolean
  /** Remembered open placement when the user collapses to hidden and toggles back open. */
  readonly lastOpenPlacement: Exclude<AppAgentPanePlacement, "hidden">
}

const isPlain = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

export function clampAgentPaneSize(value: unknown, fallback = AGENT_PANE_DEFAULT_DOCK_SIZE): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback
  return Math.min(AGENT_PANE_MAX_SIZE, Math.max(AGENT_PANE_MIN_SIZE, Math.round(value)))
}

export function defaultSizeForPlacement(placement: AppAgentPanePlacement): number {
  if (placement === "bottom") return AGENT_PANE_DEFAULT_BOTTOM_SIZE
  if (placement === "floating") return AGENT_PANE_DEFAULT_DRAWER_SIZE
  return AGENT_PANE_DEFAULT_DOCK_SIZE
}

export function presetForPlacement(placement: AppAgentPanePlacement): AppAgentPanePreset {
  if (placement === "right" || placement === "left" || placement === "bottom") return "transcript"
  if (placement === "floating") return "drawer"
  if (placement === "inline-prompt") return "prompt"
  return "hidden"
}

function normalizePlacement(rawPlacement: unknown, rawPreset: unknown): AppAgentPanePlacement | null {
  if (rawPlacement === "right" || rawPlacement === "left" || rawPlacement === "bottom" || rawPlacement === "floating" || rawPlacement === "inline-prompt" || rawPlacement === "hidden") {
    return rawPlacement
  }
  if (rawPlacement === "none") return "hidden"
  if (rawPlacement === "drawer") return "floating"
  if (rawPlacement === "prompt") return "inline-prompt"
  if (rawPlacement === undefined) {
    if (rawPreset === "transcript") return "right"
    if (rawPreset === "drawer") return "floating"
    if (rawPreset === "prompt") return "inline-prompt"
    if (rawPreset === "hidden") return "hidden"
  }
  return null
}

/** Parses a manifest `ui.agentPanel` / `ui.agentPane` declaration or a bridge layout request. */
export function parseAgentPaneConfig(input: unknown, strict = false): AppAgentPaneConfig | null {
  if (!strict && typeof input === "string") {
    const placement = normalizePlacement(input, undefined)
    if (!placement) return null
    return {
      placement,
      preset: presetForPlacement(placement),
      size: defaultSizeForPlacement(placement),
      drawerOpen: false,
    }
  }
  if (!isPlain(input)) {
    if (strict) throw coded("INVALID_AGENT_PANE", "Agent pane layout must be an object")
    return null
  }
  const placement = normalizePlacement(input.placement, input.preset)
  if (!placement) {
    if (strict) throw coded("INVALID_AGENT_PANE", "Agent pane placement must be right, left, bottom, floating, inline-prompt, or hidden")
    return null
  }
  const rawSize = input.size ?? input.width ?? input.height
  if (rawSize !== undefined) {
    if (typeof rawSize !== "number" || !Number.isFinite(rawSize)) {
      if (strict) throw coded("INVALID_AGENT_PANE", "Agent pane size must be a finite number")
      return null
    }
    if (strict && (rawSize < AGENT_PANE_MIN_SIZE || rawSize > AGENT_PANE_MAX_SIZE)) {
      throw coded("INVALID_AGENT_PANE", `Agent pane size must be between ${AGENT_PANE_MIN_SIZE} and ${AGENT_PANE_MAX_SIZE} CSS pixels`)
    }
  }
  const size = clampAgentPaneSize(rawSize, defaultSizeForPlacement(placement))
  const preset = presetForPlacement(placement)
  const drawerOpen = placement === "floating" ? (typeof input.open === "boolean" ? input.open : false) : false
  return { placement, preset, size, drawerOpen }
}

export const defaultAgentPaneConfig: AppAgentPaneConfig = Object.freeze({
  placement: "hidden",
  preset: "hidden",
  size: AGENT_PANE_DEFAULT_DOCK_SIZE,
  drawerOpen: false,
})

/** Default signed-manifest Agent Pane placement when `ui.agentPanel` / `ui.agentPane` is omitted. */
export const manifestDefaultAgentPaneConfig: AppAgentPaneConfig = defaultAgentPaneConfig

/** Extracts the verified bundle manifest's `ui.agentPane` / `ui.agentPanel` default without trusting unparsed fields. */
export function readManifestAgentPane(bundle: unknown): AppAgentPaneConfig {
  if (!isPlain(bundle) || typeof bundle.manifest !== "string") return manifestDefaultAgentPaneConfig
  try {
    const manifest = JSON.parse(bundle.manifest) as unknown
    if (!isPlain(manifest) || !isPlain(manifest.ui)) return manifestDefaultAgentPaneConfig
    const spec = manifest.ui.agentPane ?? manifest.ui.agentPanel
    if (spec === undefined) return manifestDefaultAgentPaneConfig
    if (spec === null) return defaultAgentPaneConfig
    return parseAgentPaneConfig(spec, false) ?? manifestDefaultAgentPaneConfig
  } catch {
    return manifestDefaultAgentPaneConfig
  }
}

export function initialAgentPaneState(config: AppAgentPaneConfig = defaultAgentPaneConfig): AppAgentPaneState {
  return {
    ...config,
    usesDefaultDock: config === manifestDefaultAgentPaneConfig,
    userOverridden: false,
    lastOpenPlacement: config.placement === "hidden" ? "floating" : config.placement,
  }
}

/** Records a manifest's preferred Agent Pane placement/size while keeping the pane closed until the person opens it. */
export function applyManifestAgentPane(state: AppAgentPaneState, config: AppAgentPaneConfig): AppAgentPaneState {
  if (state.userOverridden) return state
  return {
    ...defaultAgentPaneConfig,
    size: config.size,
    usesDefaultDock: false,
    userOverridden: false,
    lastOpenPlacement: config.placement === "hidden" ? state.lastOpenPlacement : config.placement,
  }
}

/** Records a runtime hint from the App bridge (`setAgentPane` / `setAgentPanel`); never auto-opens the pane and user overrides always win. */
export function applyAppAgentPaneHint(state: AppAgentPaneState, hint: AppAgentPaneConfig): AppAgentPaneState {
  if (state.userOverridden) return state
  return {
    ...defaultAgentPaneConfig,
    size: hint.size,
    userOverridden: false,
    lastOpenPlacement: hint.placement === "hidden" ? state.lastOpenPlacement : hint.placement,
  }
}

/** User toggle from trusted chrome: reveals or collapses the Agent Pane and locks user precedence. */
export function userToggleAgentPane(
  state: AppAgentPaneState,
  preferredOpenPlacement?: Exclude<AppAgentPanePlacement, "hidden">,
): AppAgentPaneState {
  if (state.placement === "floating") {
    return { ...state, drawerOpen: !state.drawerOpen, userOverridden: true }
  }
  if (state.placement === "hidden") {
    const placement = preferredOpenPlacement ?? state.lastOpenPlacement
    return {
      ...state,
      placement,
      preset: presetForPlacement(placement),
      drawerOpen: placement === "floating",
      userOverridden: true,
    }
  }
  return {
    ...state,
    placement: "hidden",
    preset: "hidden",
    drawerOpen: false,
    lastOpenPlacement: state.placement,
    userOverridden: true,
  }
}

/** User explicitly chooses a layout placement/preset from trusted chrome. */
export function userSelectAgentPanePlacement(state: AppAgentPaneState, placement: AppAgentPanePlacement): AppAgentPaneState {
  return {
    placement,
    preset: presetForPlacement(placement),
    size: clampAgentPaneSize(state.size, defaultSizeForPlacement(placement)),
    drawerOpen: placement === "floating",
    userOverridden: true,
    lastOpenPlacement: placement === "hidden" ? state.lastOpenPlacement : placement,
  }
}

/** User resizes a docked or floating Agent Pane within [120, 1200] CSS pixels. */
export function userResizeAgentPane(state: AppAgentPaneState, nextSize: number): AppAgentPaneState {
  return {
    ...state,
    size: clampAgentPaneSize(nextSize, state.size),
    userOverridden: true,
  }
}

export const isAgentPaneVisible = (state: AppAgentPaneState): boolean =>
  state.placement !== "hidden" && (state.placement !== "floating" || state.drawerOpen)
