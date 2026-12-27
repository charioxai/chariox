// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared secure-context check for every browser microphone entry point (row 1825):
// when a page is opened over plain non-loopback HTTP, browsers hide navigator.mediaDevices;
// every microphone surface shows one plain sentence naming the https requirement and the
// matching https address whenever this page's host can safely be upgraded.

export interface SecurePageLocation {
  readonly protocol?: string
  readonly hostname?: string
  readonly port?: string
  readonly pathname?: string
}

export interface SecurePageEnvironment {
  readonly isSecureContext?: boolean | undefined
  readonly location?: SecurePageLocation | null | undefined
}

function currentEnvironment(): SecurePageEnvironment {
  const view = globalThis as unknown as {
    readonly isSecureContext?: boolean
    readonly location?: SecurePageLocation
    readonly window?: {
      readonly isSecureContext?: boolean
      readonly location?: SecurePageLocation
    }
  }
  return {
    isSecureContext: view.isSecureContext ?? view.window?.isSecureContext,
    location: view.location ?? view.window?.location,
  }
}

function isIpLiteral(hostname: string): boolean {
  return /^\d{1,3}(?:\.\d{1,3}){3}$/.test(hostname) || hostname.includes(":") || hostname.startsWith("[")
}

/**
 * Returns the `https://` address for the current `http://` page when its host is a public/named
 * domain on the default HTTP port (never fabricating links for LAN IPs, `.local` hosts, or custom ports,
 * and never echoing query parameters or URL fragments).
 */
export function knownHttpsAddress(location?: SecurePageLocation | null): string | null {
  if (location?.protocol !== "http:") return null
  const host = (location.hostname ?? "").trim().toLowerCase()
  if (!host || !host.includes(".") || isIpLiteral(host)) return null
  if (host === "localhost" || host.endsWith(".localhost") || host.endsWith(".local")) return null
  if (location.port && location.port !== "80") return null
  const rawPath = location.pathname ?? ""
  const path = rawPath && rawPath !== "/" ? rawPath : ""
  return `https://${host}${path}`
}

/**
 * Returns the shared user-facing sentence when this page has no secure context (`isSecureContext === false`),
 * or `null` when the page is secure (or running in a non-browser environment where `isSecureContext` is undefined).
 */
export function insecureMicrophoneMessage(env: SecurePageEnvironment = currentEnvironment()): string | null {
  if (env.isSecureContext !== false) return null
  const httpsAddress = knownHttpsAddress(env.location)
  return httpsAddress
    ? `The microphone needs an https address. Open ${httpsAddress} and try again.`
    : "The microphone needs an https address. Open this page at its https address and try again."
}
