// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react"
import { providerRegistryVersion, subscribeProviderRegistry } from "@chariox/terminal-domain"

/** Subscribes a component to the kernel-advertised provider registry so names, order and account lists update when the catalog arrives. */
export function useProviderRegistry(): number {
  return useSyncExternalStore(subscribeProviderRegistry, providerRegistryVersion, providerRegistryVersion)
}
