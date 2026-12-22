// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import { providerMarkPaths } from "./provider-icon-paths.js"

const providerFamily = (provider: string) => provider === "claude-p" || provider === "claude-headless" ? "claude" : provider

export function hasProviderIcon(provider: string): boolean {
  return Boolean(providerMarkPaths[providerFamily(provider)])
}

/** The mark of a provider the shell knows; any other provider gets an empty box of the same size. */
export const ProviderIcon = memo(function ProviderIcon({ provider }: { readonly provider: string }) {
  const family = providerFamily(provider)
  const mark = providerMarkPaths[family]
  return (
    <svg className={mark ? `provider-icon provider-icon-${family}` : "provider-icon"} viewBox="0 0 24 24" aria-hidden="true">
      {mark ? <path d={mark.d} {...(mark.evenOdd ? { fillRule: "evenodd" as const } : {})} /> : null}
    </svg>
  )
})
