// SPDX-License-Identifier: AGPL-3.0-only
// Pure launch, navigation, popup, and permission policy for the Chariox Electron host.
// Keeps Electron strictly on Chariox's own local kernel UI or configured Cloud control plane
// (with bounded OIDC/WorkOS/Auth0 redirect tracking during /auth/ sign-in), never embeds a
// general-purpose browser, and fences renderer permissions away from untrusted/srcdoc frames.

export const DEFAULT_CLOUD_CONTROL_PLANE_URL = "https://chariox.com"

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
  isTrustedAppOrigin(rawUrl: string | null | undefined): boolean
  evaluatePermission(permission: string, requestingUrl: string | null | undefined, topLevelUrl?: string | null): boolean
  createWebContentsGuard(): ElectronWebContentsGuard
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
      return {
        get activeAuthOrigin() {
          return authOrigin
        },
        onWillRedirect(currentUrl, nextUrl) {
          if (isTrustedAppOrigin(nextUrl)) {
            authOrigin = null
            pendingAuthRedirect = isControlPlaneAuthStart(nextUrl, controlPlaneOrigin)
            return "allow"
          }
          const parsedNext = URL.parse(nextUrl)
          if (parsedNext?.protocol === "https:" && parsedNext.origin !== "null"
            && (pendingAuthRedirect || isControlPlaneAuthStart(currentUrl, controlPlaneOrigin) || authOrigin !== null)) {
            authOrigin = parsedNext.origin
            pendingAuthRedirect = false
            return "allow"
          }
          return "deny"
        },
        onWillNavigate(_currentUrl, nextUrl) {
          if (isTrustedAppOrigin(nextUrl)) {
            authOrigin = null
            pendingAuthRedirect = isControlPlaneAuthStart(nextUrl, controlPlaneOrigin)
            return "allow"
          }
          const parsedNext = URL.parse(nextUrl)
          if (authOrigin !== null && parsedNext?.protocol === "https:" && parsedNext.origin === authOrigin) {
            return "allow"
          }
          if (parsedNext?.protocol === "https:") {
            return "open-external"
          }
          return "deny"
        },
        onDidNavigate(url) {
          if (isTrustedAppOrigin(url)) {
            authOrigin = null
            pendingAuthRedirect = isControlPlaneAuthStart(url, controlPlaneOrigin)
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
