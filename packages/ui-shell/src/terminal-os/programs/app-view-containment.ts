// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Client-side AV1 Desktop containment detection (Stage 1 Plan Section 4.3 items 0 and 1).
// Untrusted App views require Chariox Desktop's dedicated restricted Chromium host
// (loopback-only resolver + fresh restricted profile) so ordinary browser tabs fail closed for them.
// The kernel decides the tier from the package signer; trusted Apps open in every client.
import type { AppViewTier } from "@chariox/app-view-host/delivery.mjs"

export interface DesktopHostAttestation {
  readonly kind: "chariox-desktop"
  readonly containment: "av1-restricted-chromium"
  readonly loopbackPort: number
}

export type ContainmentCheck =
  | { readonly allowed: true; readonly attestation: DesktopHostAttestation | null }
  | { readonly allowed: false; readonly guidance: string }

const isLoopbackHost = (hostname: string): boolean => {
  const normalized = hostname.trim().toLowerCase()
  return normalized === "127.0.0.1" || normalized === "localhost" || normalized === "[::1]"
}

/** Reads the Chariox Desktop host attestation exposed by the trusted local Desktop shell, if present. */
export function readDesktopHostAttestation(view: Window | null | undefined): DesktopHostAttestation | null {
  if (!view) return null
  try {
    const candidate = (view as unknown as Record<string, unknown>).__charioxDesktopHost
    if (!candidate || typeof candidate !== "object" || Array.isArray(candidate)) return null
    const record = candidate as Record<string, unknown>
    if (record.kind !== "chariox-desktop" || record.containment !== "av1-restricted-chromium") return null
    if (typeof record.loopbackPort !== "number" || !Number.isSafeInteger(record.loopbackPort) || record.loopbackPort < 1 || record.loopbackPort > 65535) return null
    const hostname = view.location?.hostname ?? ""
    if (!isLoopbackHost(hostname)) return null
    return { kind: "chariox-desktop", containment: "av1-restricted-chromium", loopbackPort: record.loopbackPort }
  } catch {
    return null
  }
}

/** Follows the kernel's tier: a trusted (Chariox-signed) App opens in any client; an untrusted one only inside Chariox Desktop's AV1 host. */
export function checkAppViewContainment(view: Window | null | undefined, tier: AppViewTier): ContainmentCheck {
  const attestation = readDesktopHostAttestation(view)
  if (attestation || tier.kind === "trusted") return { allowed: true, attestation }
  return { allowed: false, guidance: "Open Apps in Chariox Desktop." }
}
