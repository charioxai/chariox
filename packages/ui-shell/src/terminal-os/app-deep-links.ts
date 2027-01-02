// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pure rich App deep-link matcher for Agent Pane transcripts (Stage 1 Plan Section 4.3.5).
// Recognizes canonical `chariox-app://<appId>/<route>` URIs and manifest-declared HTTPS `ui.links` matchers,
// while strictly rejecting unsafe schemes (`javascript:`, `data:`, `file:`, `vbscript:`, `blob:`, `http:`).
import type { AppLinkPattern, AppWindowMode } from "@chariox/terminal-domain"

export interface AppLinkDescriptor {
  readonly kernelId?: string
  readonly installationId: string
  readonly appId: string
  readonly name: string
  readonly icon: string | null
  readonly generation?: string
  readonly windowMode?: AppWindowMode
  readonly links?: readonly AppLinkPattern[]
  readonly channel?: "dev" | "release"
  readonly devRoomId?: string | null
  /** False when the machine hosting this installation is offline; skipped in favor of online own machines. */
  readonly online?: boolean
  /** True when the machine belongs to another person (shared/guest Room); never matched for conversation links. */
  readonly shared?: boolean
  /** False when the App still needs an account connected before claiming external web links. */
  readonly linksReady?: boolean
}

export interface AppLinkResolutionScope {
  readonly kernelId?: string | null
  readonly roomId?: string | null
  /** Currently selected own machine in the shell, preferred after the originating machine. */
  readonly selectedKernelId?: string | null
}

export interface MatchedAppDeepLink {
  readonly kernelId?: string
  readonly installationId: string
  readonly appId: string
  readonly name: string
  readonly icon: string | null
  readonly windowMode?: AppWindowMode
  readonly route: string
  readonly params: Readonly<Record<string, string>>
  readonly href: string
  readonly title: string
}

export interface AppNavigationRequest {
  readonly route: string
  readonly params: Readonly<Record<string, string>>
  readonly nonce: string | number
}

const allowedSchemes = new Set(["chariox-app:", "https:"])
const paramSegment = /^\{([A-Za-z][A-Za-z0-9_]{0,31})\}$/
const safeAppIdPattern = /^[a-z0-9][a-z0-9._-]{0,127}$/i
const safeIconDataUrl = /^data:image\/(?:png|svg\+xml);base64,[A-Za-z0-9+/]+={0,2}$/
// Match vendored call-bridge.mjs readHostEvent / readNavigateParams limits so
// every matched deep link can be delivered over the App MessagePort without being dropped.
const maxNavigateRouteChars = 512
const maxNavigateParams = 32
const maxNavigateParamKeyChars = 64
const maxNavigateParamValueChars = 512
const forbiddenParamKeys = new Set(["__proto__", "constructor", "prototype"])
const asciiControlChar = /[\u0000-\u001F\u007F]/

function isValidNavigateRoute(route: string): boolean {
  return route.length > 0 && route.length <= maxNavigateRouteChars && !asciiControlChar.test(route)
}

function validateNavigateParams(entries: Iterable<readonly [string, string]>): Record<string, string> | null {
  const params = new Map<string, string>()
  for (const [key, value] of entries) {
    if (!key || key.length > maxNavigateParamKeyChars || forbiddenParamKeys.has(key) || asciiControlChar.test(key)) {
      return null
    }
    if (value.length > maxNavigateParamValueChars || asciiControlChar.test(value)) {
      return null
    }
    params.set(key, value)
    if (params.size > maxNavigateParams) return null
  }
  return Object.fromEntries(params)
}

/** Checks whether an `href` uses an explicitly safe clickable scheme (never `javascript:`, `data:`, `file:`, `vbscript:`, `blob:`). */
export function isSafeLinkHref(href: string): boolean {
  const trimmed = href.trim()
  if (!trimmed || /[\u0000-\u001F\u007F]/.test(trimmed)) return false
  try {
    const url = new URL(trimmed)
    return url.protocol === "https:" || url.protocol === "http:" || url.protocol === "mailto:" || url.protocol === "chariox-app:"
  } catch {
    return false
  }
}

function badSegment(segment: string): boolean {
  if (segment === "." || segment === "..") return true
  try {
    const d = decodeURIComponent(segment)
    return d === "." || d === ".." || d.includes("/") || d.includes("\\") || /[\u0000-\u001F\u007F]/.test(d)
  } catch {
    return true
  }
}

function splitPathSegments(pathname: string): string[] | null {
  const stripped = pathname.replace(/^\/+|\/+$/g, "")
  if (!stripped) return []
  const parts = stripped.split("/")
  return parts.some(part => !part || badSegment(part)) ? null : parts
}

function matchPathTemplate(templatePath: string, actualPath: string): Record<string, string> | null {
  const templateSegments = splitPathSegments(templatePath)
  const actualSegments = splitPathSegments(actualPath)
  if (!templateSegments || !actualSegments || templateSegments.length !== actualSegments.length) return null
  const params: Record<string, string> = {}
  for (let i = 0; i < templateSegments.length; i++) {
    const expected = decodeURIComponent(templateSegments[i]!)
    const actual = decodeURIComponent(actualSegments[i]!)
    const capture = paramSegment.exec(expected)
    if (capture) params[capture[1]!] = actual
    else if (expected !== actual) return null
  }
  return params
}

function hasRawTraversal(href: string): boolean {
  const afterScheme = (href.split(/[?#]/, 1)[0] ?? "").replace(/^[a-z][a-z0-9+.-]*:\/\//i, "")
  const slashIndex = afterScheme.indexOf("/")
  return slashIndex !== -1 && afterScheme.slice(slashIndex + 1).split("/").some(badSegment)
}

function substituteRoute(routeTemplate: string, params: Readonly<Record<string, string>>): string | null {
  const segments = splitPathSegments(routeTemplate)
  if (!segments) return null
  const built = segments.map(segment => {
    const capture = paramSegment.exec(segment)
    if (!capture) return segment
    const value = params[capture[1]!]
    return value === undefined ? null : encodeURIComponent(value)
  })
  if (built.some(part => part === null)) return null
  return `/${built.join("/")}`
}

function safeIcon(icon: string | null): string | null {
  return typeof icon === "string" && safeIconDataUrl.test(icon) ? icon : null
}

const titlePlaceholder = /\{([A-Za-z][A-Za-z0-9_]{0,31})\}/g

function interpolateLinkTitle(template: string | undefined, params: Readonly<Record<string, string>>): string | undefined {
  if (!template) return undefined
  let missing = false
  const rendered = template.replace(titlePlaceholder, (_full, key: string) => {
    if (!Object.prototype.hasOwnProperty.call(params, key)) {
      missing = true
      return ""
    }
    return params[key]!
  }).trim()
  if (missing || !rendered || /\{[^}]*\}/.test(rendered)) return undefined
  return rendered
}

function buildMatch(app: AppLinkDescriptor, route: string, params: Readonly<Record<string, string>>, href: string, titleTemplate?: string): MatchedAppDeepLink {
  const title = interpolateLinkTitle(titleTemplate, params) ?? (route === "/" ? app.name : `${app.name} · ${route.slice(1)}`)
  return {
    ...(app.kernelId ? { kernelId: app.kernelId } : {}),
    installationId: app.installationId,
    appId: app.appId,
    name: app.name,
    icon: safeIcon(app.icon),
    ...(app.windowMode ? { windowMode: app.windowMode } : {}),
    route,
    params,
    href,
    title,
  }
}

/**
 * Filters and ranks candidate App installations deterministically for conversation links:
 * 1) Never match another person's machine (`shared === true`) or an offline machine (`online === false`).
 * 2) External HTTPS links require a connected App (`linksReady !== false`); `chariox-app://` prefers connected first.
 * 3) Never match another Room's `dev` installation; within the originating machine, prefer that Room's `dev`
 *    installation ahead of its `release` installation.
 * 4) If the originating machine has no eligible install (or is shared/offline/unconnected), fall through
 *    deterministically to the selected own online machine, then remaining own online machines in outline order.
 */
function scopedCandidates(
  apps: readonly AppLinkDescriptor[],
  scope: AppLinkResolutionScope | undefined,
  requireReady: boolean,
): readonly AppLinkDescriptor[] {
  const kernelId = scope?.kernelId ?? null
  const roomId = scope?.roomId ?? null
  const selectedKernelId = scope?.selectedKernelId ?? null

  const tier = (app: AppLinkDescriptor): number | null => {
    if (app.shared === true || app.online === false) return null
    if (requireReady && app.linksReady === false) return null
    if (app.channel === "dev") {
      if (roomId && app.devRoomId === roomId && (!kernelId || app.kernelId === kernelId)) {
        return app.linksReady === false ? 4 : 0
      }
      return null
    }
    const base = kernelId && app.kernelId === kernelId ? 1
      : selectedKernelId && app.kernelId === selectedKernelId ? 2
        : 3
    return app.linksReady === false ? base + 4 : base
  }

  const buckets: AppLinkDescriptor[][] = [[], [], [], [], [], [], [], []]
  for (const app of apps) {
    const rank = tier(app)
    if (rank !== null) buckets[rank]!.push(app)
  }
  return buckets.flat()
}

/**
 * Matches a URL against installed Apps scoped to the viewer's own online connected machines:
 * 1) Canonical `chariox-app://<appId>/<route>` URIs.
 * 2) Manifest-declared HTTPS `ui.links[].external` templates (e.g. `https://github.com/{owner}/{repo}/pull/{number}`).
 */
export function matchAppDeepLink(
  href: string,
  apps: readonly AppLinkDescriptor[],
  scope?: AppLinkResolutionScope,
): MatchedAppDeepLink | null {
  const trimmed = href.trim()
  if (!trimmed || trimmed.length > 2048 || /[\u0000-\u001F\u007F]/.test(trimmed) || hasRawTraversal(trimmed)) return null
  let url: URL
  try { url = new URL(trimmed) } catch { return null }
  if (!allowedSchemes.has(url.protocol)) return null

  const candidates = scopedCandidates(apps, scope, url.protocol === "https:")

  if (url.protocol === "chariox-app:") {
    const targetAppId = url.hostname.toLowerCase()
    if (!targetAppId || !safeAppIdPattern.test(targetAppId)) return null
    const app = candidates.find(entry => entry.appId.toLowerCase() === targetAppId)
    if (!app) return null
    const segments = splitPathSegments(url.pathname)
    if (segments === null) return null
    const route = segments.length > 0 ? `/${segments.join("/")}` : "/"
    if (!isValidNavigateRoute(route)) return null
    const paramEntries: [string, string][] = Array.from(url.searchParams.entries())
    let matchedTitle: string | undefined
    for (const link of app.links ?? []) {
      const captured = matchPathTemplate(link.route, route)
      if (captured) { paramEntries.push(...Object.entries(captured)); matchedTitle = link.title; break }
    }
    const params = validateNavigateParams(paramEntries)
    return params ? buildMatch(app, route, params, trimmed, matchedTitle) : null
  }

  for (const app of candidates) {
    for (const link of app.links ?? []) {
      if (!link.external?.startsWith("https://")) continue
      let templateUrl: URL
      try { templateUrl = new URL(link.external) } catch { continue }
      if (templateUrl.protocol !== "https:" || templateUrl.origin !== url.origin) continue
      const captured = matchPathTemplate(templateUrl.pathname, url.pathname)
      const route = captured ? substituteRoute(link.route, captured) : null
      if (!captured || !route || !isValidNavigateRoute(route)) continue
      const params = validateNavigateParams(Object.entries(captured))
      if (params) return buildMatch(app, route, params, trimmed, link.title)
    }
  }
  return null
}

/** Splits plain text around bare `chariox-app://...` URIs so inline deep links can render as chips. */
export function splitBareAppDeepLinks(text: string): readonly ({ readonly kind: "text"; readonly value: string } | { readonly kind: "uri"; readonly value: string })[] {
  const pattern = /\bchariox-app:\/\/[A-Za-z0-9._-]+(?:\/[^\s<>)"'`]*)?/g
  const parts: ({ readonly kind: "text"; readonly value: string } | { readonly kind: "uri"; readonly value: string })[] = []
  let from = 0
  for (const match of text.matchAll(pattern)) {
    const raw = match[0].replace(/[.,;:!?]+$/, "")
    if (match.index! > from) parts.push({ kind: "text", value: text.slice(from, match.index) })
    parts.push({ kind: "uri", value: raw })
    from = match.index! + raw.length
  }
  if (from < text.length) parts.push({ kind: "text", value: text.slice(from) })
  return parts
}

let deepLinkNavSeq = 0

/** Resolves a matched deep link against the visible Desktop apps (enforcing ownership, online state, and dev-Room scoping) and mints a unique navigation nonce. */
export function resolveAppDeepLinkOpen<T extends AppLinkDescriptor & { readonly kernelId: string }>(
  desktopApps: readonly T[],
  match: MatchedAppDeepLink,
  scope?: AppLinkResolutionScope,
): { readonly target: T; readonly navigation: AppNavigationRequest } | null {
  const targetKernelId = match.kernelId ?? scope?.kernelId ?? null
  const target = desktopApps.find(entry =>
    entry.installationId === match.installationId
    && entry.shared !== true
    && entry.online !== false
    && (!targetKernelId || entry.kernelId === targetKernelId)
    && (entry.channel !== "dev" || (Boolean(scope?.roomId) && entry.devRoomId === scope?.roomId && (!scope?.kernelId || entry.kernelId === scope.kernelId))),
  )
  if (!target) return null
  const nonce = typeof globalThis.crypto?.randomUUID === "function"
    ? globalThis.crypto.randomUUID()
    : `nav-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}-${++deepLinkNavSeq}`
  return { target, navigation: { route: match.route, params: match.params, nonce } }
}
