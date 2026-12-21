// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 745: list signed-in sites in a kernel's browser and sign out per site in Settings.
import type { OutlineKernel } from "../navigator/outline.js"

/** The first local protocol whose kernel speaks `signed_in_sites` and `sign_out_site` (provisional, restamped at merge). */
export const browserSignedInSitesMinimumProtocolVersion = 1040
export const kernelSupportsBrowserSignedInSites = (kernel: OutlineKernel): boolean =>
  kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= browserSignedInSitesMinimumProtocolVersion

export const browserSignedInSitesRequest = { KernelBrowser: { command: { op: "signed_in_sites" } } } as const
export const browserSignOutSiteRequest = (site: string) => ({ KernelBrowser: { command: { op: "sign_out_site", site } } } as const)

export interface BrowserSignedInSite {
  readonly site: string
  readonly cookieCount: number
}

export interface BrowserSignedInSitesResult {
  readonly state: "ready" | "stopped"
  readonly sites: readonly BrowserSignedInSite[]
}

export function parseBrowserSignedInSitesReply(reply: unknown): BrowserSignedInSitesResult {
  const result = (reply as { KernelBrowser?: { result?: { state?: unknown; sites?: unknown } } } | null | undefined)?.KernelBrowser?.result
  const state = result?.state === "stopped" ? "stopped" : "ready"
  const rawSites = Array.isArray(result?.sites) ? result.sites : []
  const sites: BrowserSignedInSite[] = []
  for (const entry of rawSites) {
    if (!entry || typeof entry !== "object") continue
    const site = (entry as { site?: unknown }).site
    const count = (entry as { cookie_count?: unknown }).cookie_count
    if (typeof site === "string" && site.length > 0 && typeof count === "number" && Number.isInteger(count) && count >= 0) {
      sites.push({ site, cookieCount: count })
    }
  }
  return { state, sites }
}
