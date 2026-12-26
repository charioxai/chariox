// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Puts a look on the shell: its theme's own token values and overrides as custom properties on the shell's root (every other token keeps
// the registry default the shell's stylesheet declares), and its light or dark base on the page, so the classic transcript markup inside
// the shell follows it.
import { builtInLook, tokenByName, tokens, type PersonLook } from "@chariox/terminal-os-model"
import type { AppViewTheme } from "@chariox/app-view-host/client.mjs"

// Public third-party App contract: light/dark + palette colours only.
const APP_PUBLIC_THEME_TOKEN_NAMES = [
  "ink", "muted",
  "paper", "panel", "desktop", "line",
  "accent", "on-accent", "action-fill", "action-label",
  "surface-selected", "surface-hover",
  "status-idle", "status-unread", "status-waiting", "warning", "danger",
] as const

// Built-in App extension: shell surfaces, glass washes, blur/rims, and radii.
const APP_BUILTIN_THEME_TOKEN_NAMES = [
  ...APP_PUBLIC_THEME_TOKEN_NAMES,
  "call-decline-fill", "call-action-label",
  "chrome", "frame-surface", "window-header-surface",
  "pane-surface", "pane-active-surface", "pane-active-header-surface", "pane-prompt-surface", "pane-focus-border",
  "mist", "glass", "lens", "body-glass", "card-glass",
  "frost", "edge", "panel-edge", "shine", "lift",
  "frame-curve", "pane-curve", "button-curve", "cut",
  "ui-font", "serif-font", "mono-font",
] as const

const APP_FONT_THEME_TOKEN_NAMES = new Set<string>(["ui-font", "serif-font", "mono-font"])
const SAFE_APP_THEME_LOOK = /^[a-z0-9-]{1,48}$/
const SAFE_APP_THEME_VALUE = /^[A-Za-z0-9#(),.%/ +-]{1,256}$/
const SAFE_APP_THEME_FONT_VALUE = /^[A-Za-z0-9"', -]{1,256}$/
const UNSAFE_APP_THEME_KEYWORD = /\b(?:url|import|expression|behavior|var|attr|env)\b/i

function isSafeThemeValue(value: string): boolean {
  if (!SAFE_APP_THEME_VALUE.test(value) || UNSAFE_APP_THEME_KEYWORD.test(value) || value.includes("//")) return false
  let depth = 0
  for (let i = 0; i < value.length; i++) {
    const ch = value[i]
    if (ch === "(") depth++
    else if (ch === ")" && --depth < 0) return false
  }
  return depth === 0
}

function isSafeFontThemeValue(value: string): boolean {
  if (!SAFE_APP_THEME_FONT_VALUE.test(value) || UNSAFE_APP_THEME_KEYWORD.test(value)) return false
  let inDouble = false
  let inSingle = false
  for (let i = 0; i < value.length; i++) {
    const ch = value[i]
    if (ch === '"' && !inSingle) inDouble = !inDouble
    else if (ch === "'" && !inDouble) inSingle = !inSingle
  }
  return !inDouble && !inSingle
}

/** Resolves CSS `light-dark(a, b)` for the active scheme while preserving nested functions. */
function resolveLightDark(value: string, base: "light" | "dark"): string {
  let out = value
  for (let guard = 0; guard < 8; guard++) {
    const idx = out.indexOf("light-dark(")
    if (idx < 0) break
    let depth = 0
    let split = -1
    let end = -1
    for (let i = idx + "light-dark(".length; i < out.length; i++) {
      const ch = out[i]
      if (ch === "(") depth++
      else if (ch === ")") {
        if (depth === 0) { end = i; break }
        depth--
      } else if (ch === "," && depth === 0 && split < 0) {
        split = i
      }
    }
    if (split < 0 || end < 0) break
    const lightPart = out.slice(idx + "light-dark(".length, split).trim()
    const darkPart = out.slice(split + 1, end).trim()
    out = out.slice(0, idx) + (base === "dark" ? darkPart : lightPart) + out.slice(end + 1)
  }
  return out
}

function resolveVarReferences(value: string, lookup: (name: string) => string | undefined): string {
  let out = value
  for (let guard = 0; guard < 6 && out.includes("var("); guard++) {
    let changed = false
    out = out.replace(/var\(--([a-z0-9-]+)(?:\s*,\s*([^()]+))?\)/gi, (_m, ref: string, fallback?: string) => {
      const hit = lookup(ref)
      if (hit) { changed = true; return hit }
      if (fallback) { changed = true; return fallback.trim() }
      return _m
    })
    if (!changed) break
  }
  return out
}

/**
 * Extracts Chariox's active scheme and theme tokens for sandboxed App Views.
 * - Default (`builtIn: false`, third-party Apps): light/dark + palette colours only (no look ID,
 *   glass washes, blur, rims, or radii).
 * - Built-in (`builtIn: true`, Chariox-signed built-in Apps): also includes look ID, shell
 *   surfaces, glass washes, blur/rim, and radii resolved from `.terminal-os[data-look] .shell`.
 */
export function appViewThemeOf(
  look: PersonLook,
  shellElement?: HTMLElement | null,
  options?: { readonly builtIn?: boolean },
): AppViewTheme {
  const builtIn = options?.builtIn === true
  const declared = new Map(look.declarations)
  const rawLook = shellElement?.closest<HTMLElement>("[data-look]")?.getAttribute("data-look")
  const shellMatchesLook = !rawLook || rawLook === look.theme
  const view = shellMatchesLook ? (shellElement?.ownerDocument?.defaultView ?? null) : null
  const computed = shellMatchesLook && shellElement && view && typeof view.getComputedStyle === "function"
    ? view.getComputedStyle(shellElement)
    : null
  const schemeRaw = computed?.colorScheme?.trim()
  const base: "light" | "dark" = schemeRaw === "light" || schemeRaw === "dark" ? schemeRaw : look.base
  const lookId = builtIn ? (look.theme || rawLook || undefined) : undefined
  const cleanLook = typeof lookId === "string" && SAFE_APP_THEME_LOOK.test(lookId) ? lookId : undefined

  const rawOf = (name: string): string | undefined => {
    const fromComputed = computed?.getPropertyValue(`--${name}`).trim()
    if (fromComputed) return fromComputed
    const fromDeclared = declared.get(name)?.trim()
    if (fromDeclared) return fromDeclared
    return tokenByName(name)?.default?.trim()
  }

  const tokenNames = builtIn ? APP_BUILTIN_THEME_TOKEN_NAMES : APP_PUBLIC_THEME_TOKEN_NAMES
  const resolvedTokens: Record<string, string> = {}
  for (const name of tokenNames) {
    let raw = rawOf(name)
    if (builtIn && !raw && name === "panel-edge") raw = rawOf("edge")
    if (builtIn && !raw && name === "cut" && (rawOf("frame-curve") || rawOf("pane-curve"))) raw = "round"
    if (!raw) continue
    raw = resolveVarReferences(raw, ref => resolvedTokens[ref] ?? rawOf(ref))
    raw = resolveLightDark(raw, base).trim()
    const safe = APP_FONT_THEME_TOKEN_NAMES.has(name) ? isSafeFontThemeValue(raw) : isSafeThemeValue(raw)
    if (safe) {
      resolvedTokens[name] = raw
    }
  }
  return cleanLook ? { base, look: cleanLook, tokens: resolvedTokens } : { base, tokens: resolvedTokens }
}

export function paintLook(host: HTMLElement, look: PersonLook): void {
  for (const token of tokens) host.style.removeProperty(`--${token.name}`)
  host.style.removeProperty("--ui-text-user")
  host.style.removeProperty("--ui-text-small-user")
  for (const [name, value] of look.declarations) {
    host.style.setProperty(`--${name}`, value)
    if (name === "ui-text") host.style.setProperty("--ui-text-user", value)
    if (name === "ui-text-small") host.style.setProperty("--ui-text-small-user", value)
  }
  host.style.colorScheme = look.base
  if (host.dataset.look !== look.theme) host.dataset.look = look.theme
  host.ownerDocument.documentElement.dataset.theme = look.base
}

/** A built-in theme by id, for surfaces that show one theme (the browser regression pages). */
export function paintTheme(host: HTMLElement, themeId: string): void {
  paintLook(host, builtInLook(themeId))
}
