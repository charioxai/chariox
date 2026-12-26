// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pure launch, navigation, popup, and permission policy for the Chariox Electron host.
// Keeps Electron strictly on Chariox's own local kernel UI or configured Cloud control plane
// (with bounded OIDC/WorkOS/Auth0 redirect tracking during /auth/ sign-in, and one bounded
// https sign-in page that the control plane redirects the app's own load to), never embeds a
// general-purpose browser, and fences renderer permissions away from untrusted/srcdoc frames.

import { join } from "node:path"
import { DEFAULT_CONTROL_PLANE_URL } from "@chariox/kernel-client/default-control-plane"

export const DEFAULT_CLOUD_CONTROL_PLANE_URL = DEFAULT_CONTROL_PLANE_URL
export const MAX_AUTH_ORIGIN_HOPS = 6
export const MAX_SIGN_IN_HOP_STEPS = 20
export const MAX_SIGN_IN_HOP_MS = 15 * 60_000
export const ELECTRON_ERR_ABORTED = -3
export const ELECTRON_ERR_CONNECTION_REFUSED = -102
export const LOAD_ERROR_RETRY_PREFIX = "https://retry.chariox.invalid/"

export const DESKTOP_FULLSCREEN_CHANNELS = Object.freeze({
  get: "chariox:desktop-fullscreen:get",
  set: "chariox:desktop-fullscreen:set",
  changed: "chariox:desktop-fullscreen:changed",
})

export interface DesktopFullscreenWindow {
  isDestroyed(): boolean
  isFullScreen(): boolean
  setFullScreen(flag: boolean): void
  once(event: "enter-full-screen" | "leave-full-screen" | "closed", listener: () => void): void
  removeListener(event: "enter-full-screen" | "leave-full-screen" | "closed", listener: () => void): void
}

/**
 * Only the top-level main frame on a trusted Chariox app origin may read or toggle native window full screen.
 * Opaque srcdoc App views, subframes, sign-in hosts, and untrusted origins are always denied.
 */
export function authorizeDesktopFullscreenSender(
  policy: ElectronSecurityPolicy,
  sender: {
    readonly isMainFrame: boolean
    readonly senderUrl: string | null | undefined
    readonly topLevelUrl: string | null | undefined
  },
): boolean {
  if (!sender.isMainFrame) return false
  return policy.evaluatePermission("fullscreen", sender.senderUrl, sender.topLevelUrl)
}

/**
 * Transitions a native Electron window into or out of full screen without requiring a browser user gesture,
 * settling on the window's enter/leave event (or promptly if the window is already in the requested state).
 */
export function applyDesktopFullscreen(
  win: DesktopFullscreenWindow,
  wanted: boolean,
  timeoutMs: number = 2_000,
): Promise<boolean> {
  if (win.isDestroyed()) {
    return Promise.reject(new Error("The window is closed"))
  }
  const target = Boolean(wanted)
  if (win.isFullScreen() === target) {
    return Promise.resolve(target)
  }
  const eventName = target ? "enter-full-screen" : "leave-full-screen"
  return new Promise<boolean>((resolve, reject) => {
    let settled = false
    const cleanup = () => {
      clearTimeout(timer)
      win.removeListener(eventName, onTransition)
      win.removeListener("closed", onClosed)
    }
    const finish = (value: boolean) => {
      if (settled) return
      settled = true
      cleanup()
      resolve(value)
    }
    const onTransition = () => { finish(win.isDestroyed() ? false : win.isFullScreen()) }
    const onClosed = () => {
      if (settled) return
      settled = true
      cleanup()
      reject(new Error("The window closed before changing full-screen state"))
    }
    const timer = setTimeout(() => { finish(win.isDestroyed() ? false : win.isFullScreen()) }, timeoutMs)
    win.once(eventName, onTransition)
    win.once("closed", onClosed)
    try {
      win.setFullScreen(target)
      if (!win.isDestroyed() && win.isFullScreen() === target) {
        finish(target)
      }
    } catch (error) {
      if (!settled) {
        settled = true
        cleanup()
        reject(error instanceof Error ? error : new Error(String(error)))
      }
    }
  })
}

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

/** `"stop-sign-in"`: block the step and show the in-window error; the sign-in hop cannot continue. */
export type ElectronNavigationDecision = "allow" | "open-external" | "deny" | "stop-sign-in"
export type ElectronWindowOpenDecision = "allow-app-window" | "open-external" | "deny" | "stop-sign-in"

export type SignInStopReason = "other-address" | "too-long" | "too-many-steps"

export interface ElectronWebContentsGuard {
  /** The host calls this right before its own `loadURL`; pages cannot reach it. */
  onAppLoad(url: string): void
  onDidStartNavigation(url: string): void
  onWillRedirect(currentUrl: string, nextUrl: string): "allow" | "deny"
  onWillNavigate(currentUrl: string, nextUrl: string): ElectronNavigationDecision
  onDidNavigate(url: string): void
  onWindowOpen(nextUrl: string): ElectronWindowOpenDecision
  readonly activeAuthOrigin: string | null
  /** Why the current sign-in hop was stopped, or null when none was. */
  readonly signInStopReason: SignInStopReason | null
}

export interface ElectronSecurityPolicy {
  setLocalOrigin(origin: string | null): void
  getLocalOrigin(): string | null
  isTrustedAppOrigin(rawUrl: string | null | undefined): boolean
  evaluatePermission(permission: string, requestingUrl: string | null | undefined, topLevelUrl?: string | null): boolean
  createWebContentsGuard(now?: () => number): ElectronWebContentsGuard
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

/**
 * The folder that holds a person's sign-in and local data. Electron derives it from the app name, so the
 * name people see ("Chariox") would start them in an empty one. An explicit `--user-data-dir` still wins.
 */
export function pinnedUserDataPath(appDataPath: string, hasUserDataDirSwitch: boolean): string | null {
  return hasUserDataDirSwitch ? null : join(appDataPath, "@chariox", "desktop")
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

/** Error text for a server redirect or sign-in step the guard blocked. Shows hosts only, never paths or queries. */
export function formatBlockedNavigation(params: {
  readonly reason: SignInStopReason | null
  readonly signInOrigin: string | null
  readonly blockedUrl: string
}): { readonly title: string; readonly message: string; readonly detail: string } {
  const blockedOrigin = originOf(params.blockedUrl)
  const detail = blockedOrigin ? `Blocked: ${blockedOrigin}` : "Blocked an address that is not a web page"
  if (params.reason === "too-long") {
    return { title: "Sign-in stopped", message: "Sign-in took too long. Try again.", detail }
  }
  if (params.reason === "too-many-steps") {
    return { title: "Sign-in stopped", message: "Sign-in took too many steps. Try again.", detail }
  }
  if (params.reason === "other-address") {
    return {
      title: "Sign-in stopped",
      message: `Sign-in must stay on ${params.signInOrigin ?? "one address"} and then return to Chariox. `
        + "Try again and choose a sign-in method that does not open another site.",
      detail,
    }
  }
  return {
    title: "Page blocked",
    message: "Chariox was sent to an address it does not open in this window. Try again.",
    detail,
  }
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

function httpsOriginOf(rawUrl: string): string | null {
  const parsed = URL.parse(rawUrl)
  if (!parsed || parsed.protocol !== "https:" || parsed.username || parsed.password) return null
  return parsed.origin
}

/** A sign-in page in front of the control plane: one https origin, entered by redirect, left only by returning. */
interface SignInHop {
  readonly origin: string
  readonly startedAt: number
  steps: number
  stopReason: SignInStopReason | null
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
    createWebContentsGuard(now = Date.now) {
      let authOrigin: string | null = null
      let pendingAuthRedirect = false
      let authOriginHops = 0
      let signInHop: SignInHop | null = null
      let announcedAppLoad: string | null = null
      // True only while a load the host itself started has not left the control plane yet.
      let appLoadOnControlPlane = false

      const resetAuth = (url: string): void => {
        authOrigin = null
        authOriginHops = 0
        signInHop = null
        pendingAuthRedirect = isControlPlaneAuthStart(url, controlPlaneOrigin)
      }

      const stepAuthOrigin = (nextOrigin: string): boolean => {
        if (authOrigin === nextOrigin) return true
        if (authOriginHops >= MAX_AUTH_ORIGIN_HOPS) return false
        authOrigin = nextOrigin
        authOriginHops += 1
        return true
      }

      const stepSignInHop = (hop: SignInHop, nextUrl: string): "allow" | "stop-sign-in" => {
        if (originOf(nextUrl) === controlPlaneOrigin) {
          resetAuth(nextUrl)
          return "allow"
        }
        if (hop.stopReason !== null) return "stop-sign-in"
        hop.steps += 1
        if (httpsOriginOf(nextUrl) !== hop.origin) hop.stopReason = "other-address"
        else if (now() - hop.startedAt > MAX_SIGN_IN_HOP_MS) hop.stopReason = "too-long"
        else if (hop.steps > MAX_SIGN_IN_HOP_STEPS) hop.stopReason = "too-many-steps"
        else return "allow"
        return "stop-sign-in"
      }

      return {
        get activeAuthOrigin() {
          return signInHop?.origin ?? authOrigin
        },
        get signInStopReason() {
          return signInHop?.stopReason ?? null
        },
        onAppLoad(url) {
          announcedAppLoad = URL.parse(url)?.href ?? null
        },
        onDidStartNavigation(url) {
          // Electron reports the start before `will-navigate`, so a page's own navigation must not
          // end or start anything here: only the load the host announced does.
          const isAppLoad = announcedAppLoad !== null && URL.parse(url)?.href === announcedAppLoad
          announcedAppLoad = null
          appLoadOnControlPlane = isAppLoad && originOf(url) === controlPlaneOrigin
          if (isAppLoad) resetAuth(url)
        },
        onWillRedirect(currentUrl, nextUrl) {
          if (signInHop !== null) {
            return stepSignInHop(signInHop, nextUrl) === "allow" ? "allow" : "deny"
          }
          const redirectsAppLoad = appLoadOnControlPlane
          if (isTrustedAppOrigin(nextUrl)) {
            appLoadOnControlPlane = redirectsAppLoad && originOf(nextUrl) === controlPlaneOrigin
            resetAuth(nextUrl)
            return "allow"
          }
          appLoadOnControlPlane = false
          const nextOrigin = httpsOriginOf(nextUrl)
          if (nextOrigin === null) return "deny"
          if (redirectsAppLoad && !pendingAuthRedirect) {
            signInHop = { origin: nextOrigin, startedAt: now(), steps: 0, stopReason: null }
            return "allow"
          }
          if (pendingAuthRedirect || isControlPlaneAuthStart(currentUrl, controlPlaneOrigin) || authOrigin !== null) {
            pendingAuthRedirect = false
            return stepAuthOrigin(nextOrigin) ? "allow" : "deny"
          }
          return "deny"
        },
        onWillNavigate(currentUrl, nextUrl) {
          announcedAppLoad = null
          appLoadOnControlPlane = false
          if (nextUrl.startsWith(LOAD_ERROR_RETRY_PREFIX)) {
            return "deny"
          }
          if (signInHop !== null) return stepSignInHop(signInHop, nextUrl)
          if (isTrustedAppOrigin(nextUrl)) {
            resetAuth(nextUrl)
            return "allow"
          }
          const parsedNext = URL.parse(nextUrl)
          if (parsedNext?.protocol === "https:") {
            if (pendingAuthRedirect || isControlPlaneAuthStart(currentUrl, controlPlaneOrigin) || authOrigin !== null) {
              pendingAuthRedirect = false
              return stepAuthOrigin(parsedNext.origin) ? "allow" : "open-external"
            }
            return "open-external"
          }
          return "deny"
        },
        onDidNavigate(url) {
          appLoadOnControlPlane = false
          if (isTrustedAppOrigin(url)) {
            resetAuth(url)
          } else if (signInHop !== null && originOf(url) !== signInHop.origin) {
            signInHop = null
          }
        },
        onWindowOpen(nextUrl) {
          if (nextUrl.startsWith(LOAD_ERROR_RETRY_PREFIX)) {
            return "deny"
          }
          if (signInHop !== null) {
            signInHop.stopReason = "other-address"
            return "stop-sign-in"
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
