// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  browserSignedInSitesMinimumProtocolVersion,
  browserSignedInSitesRequest,
  browserSignOutSiteRequest,
  kernelSupportsBrowserSignedInSites,
  parseBrowserSignedInSitesReply,
} from "./kernel-browser-sites.js"
import type { OutlineKernel } from "../navigator/outline.js"

const kernel = (connectivity: unknown) => ({ id: "k", name: "b3", connectivity }) as unknown as OutlineKernel

test("Row 745: only a connected kernel speaking protocol 1040+ offers signed-in sites", () => {
  assert.equal(browserSignedInSitesMinimumProtocolVersion, 1040)
  assert.equal(kernelSupportsBrowserSignedInSites(kernel({ state: "connected", protocol: browserSignedInSitesMinimumProtocolVersion })), true)
  assert.equal(kernelSupportsBrowserSignedInSites(kernel({ state: "connected", protocol: browserSignedInSitesMinimumProtocolVersion - 1 })), false)
  assert.equal(kernelSupportsBrowserSignedInSites(kernel({ state: "offline", protocol: 2000 })), false)
  assert.deepEqual(browserSignedInSitesRequest, { KernelBrowser: { command: { op: "signed_in_sites" } } })
  assert.deepEqual(browserSignOutSiteRequest("github.com"), { KernelBrowser: { command: { op: "sign_out_site", site: "github.com" } } })
})

test("Row 745: parseBrowserSignedInSitesReply validates sites and stopped state", () => {
  assert.deepEqual(
    parseBrowserSignedInSitesReply({
      KernelBrowser: {
        result: {
          state: "ready",
          sites: [
            { site: "github.com", cookie_count: 3 },
            { site: "", cookie_count: 1 },
            { site: "bad.example", cookie_count: -1 },
          ],
        },
      },
    }),
    { state: "ready", sites: [{ site: "github.com", cookieCount: 3 }] },
  )
  assert.deepEqual(
    parseBrowserSignedInSitesReply({ KernelBrowser: { result: { state: "stopped", sites: [] } } }),
    { state: "stopped", sites: [] },
  )
})
