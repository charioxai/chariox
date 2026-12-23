// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
type ProviderAccountReadinessRecord = {
  readonly provider: string
  readonly state?: string | null
}

export function providerAccountsNeedRecovery(
  providers: readonly string[],
  accounts: readonly ProviderAccountReadinessRecord[],
): boolean {
  return providers.some((provider) => {
    if (!providerAccountFamily(provider)) return false
    return !accounts.some((account) => (
      providerAccountMatches(provider, account.provider)
      && providerAccountStateIsReady(account.state)
    ))
  })
}

export function providerAccountStateIsReady(state: string | null | undefined): boolean {
  // The kernel checks an unknown profile on its first prompt.
  const normalized = state?.trim().toLowerCase()
  return normalized === "authenticated" || normalized === "configured" || normalized === "unknown"
}

function providerAccountMatches(provider: string, accountProvider: string): boolean {
  const normalizedProvider = providerAccountFamily(provider)
  const normalizedAccountProvider = providerAccountFamily(accountProvider)
  return normalizedProvider.length > 0 && normalizedProvider === normalizedAccountProvider
}

function providerAccountFamily(provider: string): string {
  const normalized = provider.trim().toLowerCase()
  if (normalized === "claude" || normalized.startsWith("claude-")) return "claude"
  if (normalized === "opencode" || normalized.startsWith("opencode:")) return "opencode"
  return normalized
}
