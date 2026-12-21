// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Navigator } from "@chariox/terminal-domain"
import { ProviderAccountsRegistry } from "@chariox/terminal-domain/provider-accounts"

const accountRegistries = new WeakMap<Navigator, ProviderAccountsRegistry>()

export function accountRegistryFor(navigator: Navigator): ProviderAccountsRegistry {
  let registry = accountRegistries.get(navigator)
  if (!registry) {
    registry = new ProviderAccountsRegistry(navigator)
    accountRegistries.set(navigator, registry)
  }
  return registry
}

export function closeAccountRegistry(navigator: Navigator): void {
  const accounts = accountRegistries.get(navigator)
  if (accounts) {
    accountRegistries.delete(navigator)
    accounts.close()
  }
}
