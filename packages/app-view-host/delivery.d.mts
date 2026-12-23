// SPDX-License-Identifier: AGPL-3.0-only
export class AppViewCache {
  constructor(maxBytes?: number)
}
/** The kernel's decision from the package signer: trusted (Chariox-signed) Apps open everywhere, limited to `allowedOrigins`; untrusted ones only in Chariox Desktop. */
export type AppViewTier = { readonly kind: "trusted"; readonly allowedOrigins: readonly string[] } | { readonly kind: "untrusted" }
export interface AppViewLoadProgress {
  readonly stage: "downloading" | "verifying"
  readonly loadedBytes: number
  readonly totalBytes: number
}
export interface LoadedAppView {
  readonly descriptor: { readonly view_id: string; readonly installation_id: string; readonly generation: string; readonly package_digest: string }
  readonly bundle: unknown
  readonly trust: unknown
  readonly tier: AppViewTier
  close(): Promise<unknown>
}
export function loadClientAppView(options: { readonly rpc: (request: unknown) => Promise<unknown>; readonly kernelOwner: string; readonly installationId: string; readonly cache?: AppViewCache; readonly admit?: (tier: AppViewTier) => void | Promise<void>; readonly onProgress?: ((progress: AppViewLoadProgress) => void) | null }): Promise<LoadedAppView>
