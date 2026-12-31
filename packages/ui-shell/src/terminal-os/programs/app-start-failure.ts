// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2978 (#1924): reads the kernel's structured App start failure code (`app_on_demand.rs`)
// and returns its plain message and matching recovery action. The kernel owns the one table.

export type AppStartFailureAction = "retry" | "start" | "update-machine" | "update-app" | "open-settings"

export interface AppStartFailureDetail {
  readonly message: string
  readonly action: AppStartFailureAction
}

const ACTION_BY_CODE: Readonly<Record<string, AppStartFailureAction>> = {
  APP_START_RETRY: "retry",
  APP_START_STOPPED: "start",
  APP_START_UPDATE_MACHINE: "update-machine",
  APP_UPDATE_REQUIRED: "update-app",
  APP_START_OPEN_SETTINGS: "open-settings",
  app_update_required: "update-app",
}

const TRANSPORT_SUFFIX = /\s*\(code=[^\s)]+(?:\s+retryable=(?:true|false))?\)\s*$/i

/** Reads a kernel-classified App start failure from `OpenUserAppView` or `CallUserAppView`. */
export function readAppStartFailure(error: unknown): AppStartFailureDetail | null {
  if (!error || typeof error !== "object") return null
  const code = "code" in error && typeof (error as { readonly code?: unknown }).code === "string"
    ? (error as { readonly code: string }).code.trim()
    : ""
  const action = Object.hasOwn(ACTION_BY_CODE, code) ? ACTION_BY_CODE[code]! : undefined
  if (!action) return null
  const rawMessage = error instanceof Error
    ? error.message.trim()
    : "message" in error && typeof (error as { readonly message?: unknown }).message === "string"
      ? (error as { readonly message: string }).message.trim()
      : ""
  const cleaned = rawMessage.replace(TRANSPORT_SUFFIX, "").trim()
  const message = cleaned || (action === "start" ? "The App is stopped." : "The App did not finish starting.")
  return { message, action }
}
