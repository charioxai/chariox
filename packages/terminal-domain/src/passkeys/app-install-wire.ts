// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An App install prompt as it arrives. The first page load reads prompts, so this file stays apart from app-install.ts, whose texts load with the card.

export type AppInstallOperation = "install" | "update" | "reinstall"

/** What the kernel established about the App from its verified package; nothing else is shown. */
export interface AppInstallPrompt {
  /** The operation to read for the outcome once the owner approves. */
  readonly requestId: string
  readonly operation: AppInstallOperation
  readonly review: Readonly<Record<string, unknown>>
}

export const record = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)
export const text = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0

/** The names the kernel gives an update it begins by itself (`is_auto_update_request_id` there): its Store check, the check for Apps it can no longer run, and a new release of a built-in App. */
export const kernelUpdatePrefixes = ["store-auto-update-", "store-contract-update-", "builtin-"]
export const isKernelBegunUpdate = (requestId: string): boolean => kernelUpdatePrefixes.some(prefix => requestId.startsWith(prefix))

export function appInstallFromWire(value: unknown): AppInstallPrompt | undefined {
  if (!record(value) || !text(value["request_id"]) || !record(value["review"]) || !text(value["review"]["appId"])) return undefined
  const operation = value["operation"]
  return operation === "install" || operation === "update" || operation === "reinstall" ? { requestId: value["request_id"], operation, review: value["review"] } : undefined
}
