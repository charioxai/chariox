// SPDX-License-Identifier: AGPL-3.0-only
// Pure launch, navigation, popup, and permission policy for the Chariox Electron host.
// Keeps Electron strictly on Chariox's own local kernel UI or configured Cloud control plane
// (with bounded OIDC/WorkOS/Auth0 redirect tracking during /auth/ sign-in), never embeds a
// general-purpose browser, and fences renderer permissions away from untrusted/srcdoc frames.

import { DEFAULT_CONTROL_PLANE_URL } from "@chariox/kernel-client/default-control-plane"

export const DEFAULT_CLOUD_CONTROL_PLANE_URL = DEFAULT_CONTROL_PLANE_URL
export const MAX_AUTH_ORIGIN_HOPS = 6
export const ELECTRON_ERR_ABORTED = -3
export const ELECTRON_ERR_CONNECTION_REFUSED = -102
export const LOAD_ERROR_RETRY_PREFIX = "https://retry.chariox.invalid/"

export type ElectronLaunchMode = "auto" | "local" | "cloud"

export interface ElectronLaunchOptions {
  readonly mode: ElectronLaunchMode
  readonly controlPlaneUrl: URL
}

export interface ElectronLaunchTarget {
  readonly mode: "local" | "cloud"
  readonly url: URL
  readonly localOrigin: string | null
  readonly controlPlaneOrigin: string
}

const ALLOWED_RENDERER_PERMISSIONS = new Set<string>([
  "media",
  "notifications",
  "clipboard-read",
  "clipboard-sanitized-write",
  "fullscreen",
])

/**
 * Validates the Chariox Cloud / control-plane URL loaded by Electron.
 * Accepts `https:` origins by default; loopback `http://127.0.0.1:<port>` is accepted only
 * when explicitly supplied via config/flag for local staging or automated drills.
 */
export function controlPlaneLaunchUrl(raw: string = DEFAULT_CLOUD_CONTROL_PLANE_URL, options?: { readonly allowLoopbackHttp?: boolean }): URL {
  const trimmed = raw.trim()
  const parsed = URL.parse(trimmed)
  if (!parsed || parsed.username || parsed.password) {
    throw new Error("Invalid control-plane launch address")
  }
  const isHttps = parsed.protocol === "https:" && Boolean(parsed.hostname)
  const isLoopbackHttp = Boolean(options?.allowLoopbackHttp)
    && parsed.protocol === "http:"
    && parsed.hostname === "127.0.0.1"
    && Boolean(parsed.port)
  if (!isHttps && !isLoopbackHttp) {
    throw new Error("Invalid control-plane launch address")
  }
  if (!parsed.pathname || parsed.pathname === "/") {
    parsed.pathname = "/terminal"
  }
  return parsed
}

export function parseElectronLaunchOptions(
  argv: readonly string[],
  env: Readonly<Record<string, string | undefined>> = process.env,
): ElectronLaunchOptions {
  let mode: ElectronLaunchMode = "auto"
  const envMode = env.CHARIOX_DESKTOP_MODE?.trim().toLowerCase()
  if (envMode === "cloud" || envMode === "local" || envMode === "auto") {
    mode = envMode
  }
  let rawCloudUrl = env.CHARIOX_DESKTOP_CLOUD_URL?.trim() || env.CHARIOX_CLOUD_URL?.trim() || ""
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!
    if (arg === "--cloud") {
      mode = "cloud"
    } else if (arg === "--local") {
      mode = "local"
    } else if (arg.startsWith("--cloud-url=")) {
      rawCloudUrl = arg.slice("--cloud-url=".length).trim()
    } else if (arg === "--cloud-url" && argv[i + 1]) {
      rawCloudUrl = argv[++i]!.trim()
    }
  }
  const controlPlaneUrl = rawCloudUrl
    ? controlPlaneLaunchUrl(rawCloudUrl, { allowLoopbackHttp: true })
    : controlPlaneLaunchUrl(DEFAULT_CLOUD_CONTROL_PLANE_URL)
  return { mode, controlPlaneUrl }
}

/**
 * Resolves the initial Electron URL:
 * - `"local"`: requires a running local Chariox kernel with local UI enabled.
 * - `"cloud"`: opens the configured Chariox control plane directly.
 * - `"auto"` (default): prefers the local machine for offline-first startup, falling back
 *   cleanly to the control plane when no local kernel is running.
 */
export async function resolveElectronLaunchTarget(
  options: ElectronLaunchOptions,
  probeLocalMachine: () => Promise<URL>,
): Promise<ElectronLaunchTarget> {
  const controlPlaneOrigin = options.controlPlaneUrl.origin
  if (options.mode === "cloud") {
    return { mode: "cloud", url: options.controlPlaneUrl, localOrigin: null, controlPlaneOrigin }
  }
  if (options.mode === "local") {
    const localUrl = await probeLocalMachine()
    return { mode: "local", url: localUrl, localOrigin: localUrl.origin, controlPlaneOrigin }
  }
  try {
    const localUrl = await probeLocalMachine()
    return { mode: "local", url: localUrl, localOrigin: localUrl.origin, controlPlaneOrigin }
  } catch {
    return { mode: "cloud", url: options.controlPlaneUrl, localOrigin: null, controlPlaneOrigin }
  }
}

export type ElectronNavigationDecision = "allow" | "open-external" | "deny"
export type ElectronWindowOpenDecision = "allow-app-window" | "open-external" | "deny"

export interface ElectronWebContentsGuard {
  onDidStartNavigation(url: string): void
  onDidFailLoad(): void
  onWillRedirect(currentUrl: string, nextUrl: string): "allow" | "deny"
  onWillNavigate(currentUrl: string, nextUrl: string): ElectronNavigationDecision
  onDidNavigate(url: string): void
  onWindowOpen(nextUrl: string): ElectronWindowOpenDecision
  readonly activeAuthOrigin: string | null
}

export interface ElectronSecurityPolicy {
  setLocalOrigin(origin: string | null): void
  getLocalOrigin(): string | null
  isTrustedAppOrigin(rawUrl: string | null | undefined): boolean
  evaluatePermission(permission: string, requestingUrl: string | null | undefined, topLevelUrl?: string | null): boolean
  createWebContentsGuard(): ElectronWebContentsGuard
}

export type ElectronMenuAction = "openLocal" | "openCloud"

export type ElectronMenuRole =
  | "about"
  | "hide"
  | "hideOthers"
  | "unhide"
  | "quit"
  | "close"
  | "undo"
  | "redo"
  | "cut"
  | "copy"
  | "paste"
  | "pasteAndMatchStyle"
  | "delete"
  | "selectAll"
  | "reload"
  | "forceReload"
  | "toggleDevTools"
  | "resetZoom"
  | "zoomIn"
  | "zoomOut"
  | "togglefullscreen"
  | "minimize"
  | "zoom"
  | "front"

export type ElectronMenuItemSpec =
  | { readonly type: "separator" }
  | { readonly role: ElectronMenuRole }
  | { readonly label: string; readonly action: ElectronMenuAction }

export interface ElectronTopMenuSpec {
  readonly label: string
  readonly submenu: readonly ElectronMenuItemSpec[]
}

/**
 * Builds the native Electron application menu template cleanly across macOS and Linux/Windows,
 * ensuring Cmd+W (`close`), DevTools (`toggleDevTools`), standard Edit roles, and Chariox
 * Local/Cloud switching are always wired without colliding with in-shell shortcuts.
 */
export function buildElectronMenuSpec(platform: string, appName: string): readonly ElectronTopMenuSpec[] {
  const isMac = platform === "darwin"
  return [
    ...(isMac
      ? [
        {
          label: appName,
          submenu: [
            { role: "about" as const },
            { type: "separator" as const },
            { label: "Open Local Machine", action: "openLocal" as const },
            { label: "Open Cloud Account", action: "openCloud" as const },
            { type: "separator" as const },
            { role: "hide" as const },
            { role: "hideOthers" as const },
            { role: "unhide" as const },
            { type: "separator" as const },
            { role: "quit" as const },
          ],
        },
        {
          label: "File",
          submenu: [
            { role: "close" as const },
          ],
        },
      ]
      : [
        {
          label: "File",
          submenu: [
            { label: "Open Local Machine", action: "openLocal" as const },
            { label: "Open Cloud Account", action: "openCloud" as const },
            { type: "separator" as const },
            { role: "close" as const },
            { role: "quit" as const },
          ],
        },
      ]),
    {
      label: "Edit",
      submenu: [
        { role: "undo" },
        { role: "redo" },
        { type: "separator" },
        { role: "cut" },
        { role: "copy" },
        { role: "paste" },
        ...(isMac ? [{ role: "pasteAndMatchStyle" as const }] : []),
        { role: "delete" },
        { role: "selectAll" },
      ],
    },
    {
      label: "View",
      submenu: [
        { role: "reload" },
        { role: "forceReload" },
        { role: "toggleDevTools" },
        { type: "separator" },
        { role: "resetZoom" },
        { role: "zoomIn" },
        { role: "zoomOut" },
        { type: "separator" },
        { role: "togglefullscreen" },
      ],
    },
    {
      label: "Window",
      submenu: [
        { role: "minimize" },
        { role: "zoom" },
        ...(isMac ? [{ type: "separator" as const }, { role: "front" as const }] : [{ role: "close" as const }]),
      ],
    },
  ]
}

/**
 * Returns native right-click menu items for editable inputs or selected text.
 * Chariox's own surfaces (Files, Dock, Room browser, Machine tree) call `event.preventDefault()`
 * on `contextmenu`, so Electron only invokes this for standard text selection and form editing.
 */
export function buildContextMenuSpec(params: {
  readonly isEditable: boolean
  readonly selectionText: string
}): readonly ElectronMenuItemSpec[] {
  if (params.isEditable) {
    return [
      { role: "undo" },
      { role: "redo" },
      { type: "separator" },
      { role: "cut" },
      { role: "copy" },
      { role: "paste" },
      { type: "separator" },
      { role: "selectAll" },
    ]
  }
  if (params.selectionText.trim().length > 0) {
    return [{ role: "copy" }]
  }
  return []
}

export function isBenignLoadAbort(error: unknown): boolean {
  if (!error || typeof error !== "object") return false
  const record = error as { readonly errno?: unknown; readonly code?: unknown }
  return record.errno === ELECTRON_ERR_ABORTED || record.code === "ERR_ABORTED"
}

export function shouldRecoverLocalReload(params: {
  readonly isMainFrame: boolean
  readonly errorCode: number
  readonly validatedUrl: string
  readonly localOrigin: string | null
  readonly alreadyRetried: boolean
}): boolean {
  if (!params.isMainFrame || params.alreadyRetried || params.localOrigin === null) return false
  if (params.errorCode !== ELECTRON_ERR_CONNECTION_REFUSED) return false
  return originOf(params.validatedUrl) === params.localOrigin
}

/**
 * Picks the launch mode when reopening a window from the macOS Dock (`activate`):
 * explicit `--cloud`/`--local` flags win; in `"auto"` mode, preserve an explicit switch to Cloud
 * so `Cmd+W` + Dock click returns to Cloud rather than kicking back to the local machine.
 */
export function resolveActivateMode(
  lastSurfaceMode: "local" | "cloud",
  configuredMode: ElectronLaunchMode,
): ElectronLaunchMode {
  if (configuredMode === "cloud" || configuredMode === "local") return configuredMode
  return lastSurfaceMode === "cloud" ? "cloud" : "auto"
}

export function createLoadErrorRetryHref(nonce: string): string {
  return `${LOAD_ERROR_RETRY_PREFIX}${encodeURIComponent(nonce)}`
}

export function sanitizeDisplayUrl(rawUrl: string): string {
  const parsed = URL.parse(rawUrl)
  if (!parsed || parsed.origin === "null") return rawUrl.slice(0, 200)
  return `${parsed.origin}${parsed.pathname}`.slice(0, 200)
}

export function formatLoadErrorMessage(
  error: unknown,
  mode: "local" | "cloud",
): { readonly title: string; readonly message: string; readonly detail: string | null } {
  const title = mode === "local" ? "Cannot open local machine" : "Cannot open Chariox Cloud"
  const message = mode === "local"
    ? "Start Chariox on this machine with the local interface enabled, then try again."
    : "Check your network connection and Chariox Cloud address, then try again."
  let detail: string | null = null
  if (error && typeof error === "object") {
    const record = error as { readonly code?: unknown; readonly message?: unknown }
    if (typeof record.code === "string" && record.code.trim()) {
      detail = record.code.trim()
    } else if (typeof record.message === "string" && record.message.trim()) {
      detail = record.message.trim().slice(0, 200)
    }
  } else if (typeof error === "string" && error.trim()) {
    detail = error.trim().slice(0, 200)
  }
  return { title, message, detail }
}

function escapeHtml(raw: string): string {
  return raw
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll("\"", "&quot;")
    .replaceAll("'", "&#39;")
}

export function buildLoadErrorPageHtml(params: {
  readonly title: string
  readonly message: string
  readonly detail?: string | null
  readonly targetUrl?: string | null
  readonly retryHref: string
}): string {
  const safeTitle = escapeHtml(params.title)
  const safeMessage = escapeHtml(params.message)
  const safeTarget = params.targetUrl ? escapeHtml(sanitizeDisplayUrl(params.targetUrl)) : ""
  const safeDetail = params.detail ? escapeHtml(params.detail.slice(0, 240)) : ""
  const safeRetryHref = escapeHtml(params.retryHref)
  const metaLines = [
    safeTarget ? `<div class="meta-row" data-error-target>${safeTarget}</div>` : "",
    safeDetail ? `<div class="meta-row" data-error-detail>${safeDetail}</div>` : "",
  ].filter(Boolean).join("")

  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${safeTitle}</title>
<style>
  :root { color-scheme: light dark; }
  * { box-sizing: border-box; }
  body {
    margin: 0;
    min-height: 100vh;
    display: grid;
    place-items: center;
    padding: 24px;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    background: Canvas;
    color: CanvasText;
  }
  main {
    width: 100%;
    max-width: 440px;
    padding: 28px;
    border-radius: 14px;
    border: 1px solid color-mix(in srgb, CanvasText 16%, transparent);
    background: color-mix(in srgb, Canvas 94%, CanvasText 6%);
  }
  h1 { margin: 0 0 10px; font-size: 20px; line-height: 1.3; font-weight: 600; }
  p { margin: 0 0 16px; font-size: 14px; line-height: 1.5; opacity: 0.85; }
  .meta {
    margin: 0 0 20px;
    padding: 10px 12px;
    border-radius: 8px;
    background: color-mix(in srgb, CanvasText 7%, transparent);
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    line-height: 1.45;
    word-break: break-word;
  }
  .meta-row + .meta-row { margin-top: 4px; opacity: 0.8; }
  .actions { display: flex; gap: 10px; align-items: center; }
  .retry {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-height: 36px;
    padding: 0 16px;
    border-radius: 8px;
    background: AccentColor;
    color: AccentColorText;
    font-size: 14px;
    font-weight: 600;
    text-decoration: none;
  }
  .retry:focus-visible { outline: 2px solid AccentColor; outline-offset: 2px; }
</style>
</head>
<body>
  <main data-chariox-load-error="true">
    <h1>${safeTitle}</h1>
    <p>${safeMessage}</p>
    ${metaLines ? `<div class="meta">${metaLines}</div>` : ""}
    <div class="actions">
      <a class="retry" role="button" data-action="retry" href="${safeRetryHref}">Retry</a>
    </div>
  </main>
</body>
</html>`
}

export function buildLoadErrorDataUrl(params: {
  readonly title: string
  readonly message: string
  readonly detail?: string | null
  readonly targetUrl?: string | null
  readonly retryHref: string
}): string {
  return `data:text/html;charset=utf-8,${encodeURIComponent(buildLoadErrorPageHtml(params))}`
}

function originOf(rawUrl: string | null | undefined): string | null {
  if (!rawUrl) return null
  const parsed = URL.parse(rawUrl)
  if (!parsed || parsed.origin === "null") return null
  return parsed.origin
}

function isControlPlaneAuthStart(rawUrl: string, controlPlaneOrigin: string): boolean {
  const parsed = URL.parse(rawUrl)
  if (!parsed || parsed.origin !== controlPlaneOrigin) return false
  return parsed.pathname === "/auth" || parsed.pathname.startsWith("/auth/") || parsed.pathname === "/login"
}

const HOSTED_ACCESS_GATE_HOST_RE = /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.cloudflareaccess\.com$/
const HOSTED_ACCESS_GATE_AUXILIARY_ORIGINS = new Set<string>([
  "https://dash.cloudflare.com",
  "https://oauth-callbacks.cloudflareaccess.com",
])

function isHostedAccessGateLoginUrl(rawUrl: string, controlPlaneOrigin: string): boolean {
  const parsed = URL.parse(rawUrl)
  const controlPlane = URL.parse(controlPlaneOrigin)
  if (!parsed || !controlPlane) return false
  if (parsed.protocol !== "https:" || parsed.username || parsed.password) return false
  const gateHost = parsed.hostname.toLowerCase()
  if (!HOSTED_ACCESS_GATE_HOST_RE.test(gateHost)) return false
  const targetHost = controlPlane.hostname.toLowerCase()
  const prefix = `/cdn-cgi/access/login/${targetHost}`
  return parsed.pathname === prefix || parsed.pathname.startsWith(`${prefix}/`)
}

function isHostedAccessGateOriginAllowed(nextOrigin: string, gateOrigin: string): boolean {
  return nextOrigin === gateOrigin || HOSTED_ACCESS_GATE_AUXILIARY_ORIGINS.has(nextOrigin)
}

export function createElectronSecurityPolicy(initial: {
  readonly localOrigin: string | null
  readonly controlPlaneOrigin: string
}): ElectronSecurityPolicy {
  let localOrigin = initial.localOrigin
  const controlPlaneOrigin = initial.controlPlaneOrigin

  const isTrustedAppOrigin = (rawUrl: string | null | undefined): boolean => {
    const origin = originOf(rawUrl)
    if (!origin) return false
    return origin === controlPlaneOrigin || (localOrigin !== null && origin === localOrigin)
  }

  return {
    setLocalOrigin(origin) {
      localOrigin = origin
    },
    getLocalOrigin() {
      return localOrigin
    },
    isTrustedAppOrigin,
    evaluatePermission(permission, requestingUrl, topLevelUrl) {
      if (!ALLOWED_RENDERER_PERMISSIONS.has(permission)) return false
      if (!isTrustedAppOrigin(requestingUrl)) return false
      if (topLevelUrl !== undefined && topLevelUrl !== null && !isTrustedAppOrigin(topLevelUrl)) return false
      return true
    },
    createWebContentsGuard() {
      let authOrigin: string | null = null
      let hostedAccessGateOrigin: string | null = null
      let pendingAuthRedirect = false
      let pendingNavigationOrigin: string | null = null
      let authOriginHops = 0

      const resetAuth = (url: string): void => {
        authOrigin = null
        hostedAccessGateOrigin = null
        authOriginHops = 0
        pendingAuthRedirect = isControlPlaneAuthStart(url, controlPlaneOrigin)
      }

      const stepAuthOrigin = (nextOrigin: string): boolean => {
        if (authOrigin === nextOrigin) return true
        if (authOriginHops >= MAX_AUTH_ORIGIN_HOPS) return false
        authOrigin = nextOrigin
        authOriginHops += 1
        return true
      }

      return {
        get activeAuthOrigin() {
          return authOrigin
        },
        onDidStartNavigation(url) {
          const nextOrigin = originOf(url)
          pendingNavigationOrigin = nextOrigin
          if (isTrustedAppOrigin(url)) {
            resetAuth(url)
          }
        },
        onDidFailLoad() {
          pendingNavigationOrigin = null
        },
        onWillRedirect(currentUrl, nextUrl) {
          const sourceOrigin = pendingNavigationOrigin ?? originOf(currentUrl)
          const parsedNext = URL.parse(nextUrl)
          const nextOrigin = parsedNext && parsedNext.origin !== "null" ? parsedNext.origin : null

          if (hostedAccessGateOrigin !== null) {
            if (nextOrigin === controlPlaneOrigin) {
              resetAuth(nextUrl)
              pendingNavigationOrigin = nextOrigin
              return "allow"
            }
            if (parsedNext?.protocol === "https:" && nextOrigin !== null
              && isHostedAccessGateOriginAllowed(nextOrigin, hostedAccessGateOrigin)
              && stepAuthOrigin(nextOrigin)) {
              pendingNavigationOrigin = nextOrigin
              return "allow"
            }
            return "deny"
          }

          if (isTrustedAppOrigin(nextUrl)) {
            resetAuth(nextUrl)
            pendingNavigationOrigin = nextOrigin
            return "allow"
          }

          if (sourceOrigin === controlPlaneOrigin
            && isHostedAccessGateLoginUrl(nextUrl, controlPlaneOrigin)
            && nextOrigin !== null) {
            pendingAuthRedirect = false
            hostedAccessGateOrigin = nextOrigin
            authOrigin = nextOrigin
            authOriginHops = 1
            pendingNavigationOrigin = nextOrigin
            return "allow"
          }

          if (parsedNext?.protocol === "https:" && nextOrigin !== null
            && (pendingAuthRedirect || isControlPlaneAuthStart(currentUrl, controlPlaneOrigin) || authOrigin !== null)) {
            pendingAuthRedirect = false
            if (stepAuthOrigin(nextOrigin)) {
              pendingNavigationOrigin = nextOrigin
              return "allow"
            }
            return "deny"
          }
          return "deny"
        },
        onWillNavigate(currentUrl, nextUrl) {
          if (nextUrl.startsWith(LOAD_ERROR_RETRY_PREFIX)) {
            return "deny"
          }
          const parsedNext = URL.parse(nextUrl)
          const nextOrigin = parsedNext && parsedNext.origin !== "null" ? parsedNext.origin : null

          if (hostedAccessGateOrigin !== null) {
            if (nextOrigin === controlPlaneOrigin) {
              resetAuth(nextUrl)
              return "allow"
            }
            if (parsedNext?.protocol === "https:" && nextOrigin !== null
              && isHostedAccessGateOriginAllowed(nextOrigin, hostedAccessGateOrigin)
              && stepAuthOrigin(nextOrigin)) {
              return "allow"
            }
            return parsedNext?.protocol === "https:" ? "open-external" : "deny"
          }

          if (isTrustedAppOrigin(nextUrl)) {
            resetAuth(nextUrl)
            return "allow"
          }
          if (parsedNext?.protocol === "https:" && nextOrigin !== null) {
            if (pendingAuthRedirect || isControlPlaneAuthStart(currentUrl, controlPlaneOrigin) || authOrigin !== null) {
              pendingAuthRedirect = false
              return stepAuthOrigin(nextOrigin) ? "allow" : "open-external"
            }
            return "open-external"
          }
          return "deny"
        },
        onDidNavigate(url) {
          pendingNavigationOrigin = null
          if (isTrustedAppOrigin(url)) {
            resetAuth(url)
          }
        },
        onWindowOpen(nextUrl) {
          if (nextUrl.startsWith(LOAD_ERROR_RETRY_PREFIX)) {
            return "deny"
          }
          if (isTrustedAppOrigin(nextUrl)) {
            return "allow-app-window"
          }
          const parsedNext = URL.parse(nextUrl)
          if (parsedNext?.protocol === "https:") {
            return "open-external"
          }
          return "deny"
        },
      }
    },
  }
}
