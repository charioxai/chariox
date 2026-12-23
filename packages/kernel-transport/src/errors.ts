// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { pageRuntimeState } from "./page-runtime-state.js"
export const BrowserMutationError = pageRuntimeState("mutation-error", () => class BrowserMutationError extends Error {
  readonly payload: unknown
  readonly status: number

  constructor(message: string, payload: unknown, status: number) {
    super(message)
    this.payload = payload
    this.status = status
  }
})
export type BrowserMutationError = InstanceType<typeof BrowserMutationError>
Object.defineProperty(BrowserMutationError.prototype, "name", {
  configurable: true,
  value: "BrowserMutationError",
})

export const BrowserRequestError = pageRuntimeState("request-error", () => class BrowserRequestError extends Error {
  readonly payload: unknown
  readonly status: number
  readonly retryAfterMs: number | null

  constructor(message: string, payload: unknown, status: number, retryAfterMs: number | null = null) {
    super(message)
    this.payload = payload
    this.status = status
    this.retryAfterMs = retryAfterMs
  }
})
export type BrowserRequestError = InstanceType<typeof BrowserRequestError>
Object.defineProperty(BrowserRequestError.prototype, "name", {
  configurable: true,
  value: "BrowserRequestError",
})

export function retryAfterMsFromHeader(header: string | null, nowMs = Date.now()): number | null {
  if (!header) return null
  const seconds = /^\d+$/.test(header.trim()) ? Number(header.trim()) : NaN
  if (Number.isSafeInteger(seconds) && seconds >= 0 && seconds <= Number.MAX_SAFE_INTEGER / 1_000) {
    return seconds * 1_000
  }
  const retryAtMs = Date.parse(header)
  if (!Number.isFinite(retryAtMs)) return null
  return Math.max(0, retryAtMs - nowMs)
}

export const BrowserNetworkError = pageRuntimeState("network-error", () => class BrowserNetworkError extends Error {
  readonly path: string
  readonly cause: unknown

  constructor(path: string, cause: unknown) {
    super("Cloud request failed; check your network or CORS configuration.")
    this.path = path
    this.cause = cause
  }
})
export type BrowserNetworkError = InstanceType<typeof BrowserNetworkError>
Object.defineProperty(BrowserNetworkError.prototype, "name", {
  configurable: true,
  value: "BrowserNetworkError",
})

export const BrowserEdgeAuthError = pageRuntimeState("edge-auth-error", () => class BrowserEdgeAuthError extends Error {
  readonly accessDenied: boolean

  constructor(accessDenied: boolean) {
    super(
      accessDenied
        ? "Cloud Access denied this browser account. Use an authorized account or retry after access is granted."
        : "Cloud Access sign-in required to continue.",
    )
    this.accessDenied = accessDenied
  }
})
export type BrowserEdgeAuthError = InstanceType<typeof BrowserEdgeAuthError>
Object.defineProperty(BrowserEdgeAuthError.prototype, "name", {
  configurable: true,
  value: "BrowserEdgeAuthError",
})
