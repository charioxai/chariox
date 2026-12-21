// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelSupportsServiceTier } from "@chariox/kernel-transport/agent-configuration"

export function kernelEntrySupportsServiceTier(
  kernel: { readonly connectivity: { readonly state: string; readonly protocol?: number | null } } | null | undefined,
): boolean {
  if (!kernel) return false
  if (kernel.connectivity.state === "connected") return kernelSupportsServiceTier(kernel.connectivity.protocol)
  return kernel.connectivity.state !== "needs-update"
}
