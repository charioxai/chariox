// SPDX-License-Identifier: AGPL-3.0-only
import type { AppViewBridgeCallOptions, AppViewTheme } from "./client.mjs"

export const CALL: string
export const RESULT: string
export const NAVIGATE: string
export const EXTERNAL_FILES: string
export const THEME: string
export const VISIBILITY: string
export const APP_THEME_TOKENS: readonly string[]
export function normalizeThemePayload(theme: AppViewTheme): {
  readonly type: string
  readonly base: "light" | "dark"
  readonly tokens: Record<string, string>
}
export function readHostEvent(data: unknown): Record<string, unknown> | null
export function normalizeExternalFilesPayload(payload: {
  readonly grantIds?: readonly string[]
  readonly grant_ids?: readonly string[]
  readonly files: readonly { readonly name: string; readonly bytes: number }[]
}): {
  readonly type: string
  readonly grant_ids: readonly string[]
  readonly files: readonly { readonly name: string; readonly bytes: number }[]
}
export function serveCalls(
  port: MessagePort,
  call: (method: string, input: unknown, options?: AppViewBridgeCallOptions) => Promise<unknown>,
): (() => void) & { abortHandoff?: (handoffId: string) => void }
export function relayCalls(app: MessagePort, client: MessagePort): () => void
