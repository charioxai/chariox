// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { multidomainMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"
// Temporary display-tier-1 client for the canonical multidomain union stack.
export const minimumUserAppViewProtocol = multidomainMinimumProtocol
export type UserAppView = { view_id: string; installation_id: string; generation: string; origin: string; browser?: {tab_id: string; generation: number} | null }
export type AppFrontendAsset = { path: string; content_type: string; body_base64: string }
export type AppFrontendBundle = { entry: string; assets: AppFrontendAsset[]; content_security_policy: string; iframe_sandbox: string }
export type { UserAppKernelClient } from "@chariox/kernel-transport/app-client"
export const appSandbox = "allow-scripts allow-same-origin allow-forms"
export const appCsp = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'; sandbox allow-scripts allow-same-origin allow-forms"

// The kernel includes UTF-8 on textual assets; preserve that header verbatim.
export function assetMediaType(contentType: string): string {
  if (!/^[-a-zA-Z0-9.+]+\/[-a-zA-Z0-9.+]+(?:; charset=utf-8)?$/.test(contentType)) throw new Error("Invalid App content type")
  return contentType.split(";")[0]!
}

export function validateFrontend(view: UserAppView, frontend: AppFrontendBundle): void {
  if (!/^user-app-[a-f0-9]{32}$/.test(view.view_id) || !/^[1-9][0-9]*$/.test(view.generation)
    || !/^https:\/\/app\.a[a-f0-9]{24}\.invalid$/.test(view.origin)
    || !view.installation_id || view.installation_id.length > 128) throw new Error("Invalid machine App view identity")
  if (frontend.content_security_policy !== appCsp || frontend.iframe_sandbox !== appSandbox) throw new Error("Unsupported App sandbox policy")
  if (!Array.isArray(frontend.assets) || frontend.assets.length === 0 || frontend.assets.length > 1024) throw new Error("Invalid App bundle")
  const paths = new Set<string>()
  let bytes = 0
  for (const asset of frontend.assets) {
    if (!/^[a-zA-Z0-9_./-]+$/.test(asset.path) || asset.path.startsWith("/")
      || asset.path.split("/").some(p => !p || p === "." || p === "..")
      || paths.has(asset.path)
      || !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(asset.body_base64)) throw new Error("Invalid App asset")
    assetMediaType(asset.content_type)
    bytes += atob(asset.body_base64).length
    if (bytes > 2 * 1024 * 1024) throw new Error("App bundle exceeds machine limit")
    paths.add(asset.path)
  }
  if (!paths.has(frontend.entry) || assetMediaType(frontend.assets.find(a => a.path === frontend.entry)!.content_type) !== "text/html") throw new Error("Missing App HTML entry")
}
