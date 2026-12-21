// SPDX-FileCopyrightText: Chariox contributors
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
      let pendingAuthRedirect = false
      let authOriginHops = 0

      const resetAuth = (url: string): void => {
        authOrigin = null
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
        onWillRedirect(currentUrl, nextUrl) {
          if (isTrustedAppOrigin(nextUrl)) {
            resetAuth(nextUrl)
            return "allow"
          }
          const parsedNext = URL.parse(nextUrl)
          if (parsedNext?.protocol === "https:" && parsedNext.origin !== "null"
            && (pendingAuthRedirect || isControlPlaneAuthStart(currentUrl, controlPlaneOrigin) || authOrigin !== null)) {
            pendingAuthRedirect = false
            return stepAuthOrigin(parsedNext.origin) ? "allow" : "deny"
          }
          return "deny"
        },
        onWillNavigate(currentUrl, nextUrl) {
          if (isTrustedAppOrigin(nextUrl)) {
            resetAuth(nextUrl)
            return "allow"
          }
          const parsedNext = URL.parse(nextUrl)
          if (parsedNext?.protocol === "https:" && parsedNext.origin !== "null") {
            if (pendingAuthRedirect || isControlPlaneAuthStart(currentUrl, controlPlaneOrigin) || authOrigin !== null) {
              pendingAuthRedirect = false
              return stepAuthOrigin(parsedNext.origin) ? "allow" : "open-external"
            }
            return "open-external"
          }
          return "deny"
        },
        onDidNavigate(url) {
          if (isTrustedAppOrigin(url)) {
            resetAuth(url)
          }
        },
        onWindowOpen(nextUrl) {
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
