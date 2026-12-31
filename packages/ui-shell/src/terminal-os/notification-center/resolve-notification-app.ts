// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"

/**
 * Resolves an installed App on the exact originating machine for an App notification.
 * Supports both canonical `appId` and `install:<installationId>` fallback; never redirects to another machine.
 */
export function resolveNotificationAppEntry<T extends { readonly kernelId: KernelId; readonly appId: string; readonly installationId?: string }>(
  machineApps: readonly T[],
  kernelId: KernelId,
  appId: string,
): T | null {
  const installationId = appId.startsWith("install:") ? appId.slice("install:".length).trim() : ""
  return machineApps.find(entry =>
    entry.kernelId === kernelId
    && (entry.appId === appId || (installationId.length > 0 && entry.installationId === installationId))) ?? null
}
