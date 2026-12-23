// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
type ProviderMarkFamily = string

// The marks the web ships, by provider id: a visual asset, not a list of providers. A provider without one shows none.
const providerMarkAssetUrls: Record<ProviderMarkFamily, string> = {
  codex: new URL("../assets/providers/codex.svg", import.meta.url).href,
  claude: new URL("../assets/providers/claude.svg", import.meta.url).href,
  opencode: new URL("../assets/providers/opencode.svg", import.meta.url).href,
  antigravity: new URL("../assets/providers/antigravity.svg", import.meta.url).href,
}


export function providerMarkAssetUrl(family: ProviderMarkFamily): string | null {
  return providerMarkAssetUrls[family] ?? null
}

export function providerMarkAssetUrlList(): string[] {
  return Object.values(providerMarkAssetUrls)
}
