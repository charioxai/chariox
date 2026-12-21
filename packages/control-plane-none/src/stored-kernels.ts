// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ClientStorageKey } from "@chariox/terminal-domain"

/**
 * A kernel this client reaches through a self-hosted relay. The relay token
 * only opens the relay; the kernel admits this client's relay key once the
 * pairing link was joined (`paired`).
 */
export type StoredKernel = {
  readonly kernelId: string
  readonly displayName: string
  readonly relayUrl: string
  readonly relayToken: string
  readonly terminalId: string
  readonly admission: { readonly state: "pairing"; readonly link: string } | { readonly state: "paired" }
}

export const storedKernelsKey: ClientStorageKey<readonly StoredKernel[]> = {
  name: "chariox.selfhosted.kernels.v1",
  parse(stored) {
    let value: unknown
    try { value = JSON.parse(stored) } catch { return undefined }
    if (!Array.isArray(value) || !value.every(isStoredKernel)) return undefined
    return value
  },
  serialize: kernels => JSON.stringify(kernels),
}

function isStoredKernel(value: unknown): value is StoredKernel {
  const kernel = value as Record<string, unknown> | null
  const admission = kernel?.admission as Record<string, unknown> | undefined
  return Boolean(kernel) && ["kernelId", "displayName", "relayUrl", "relayToken", "terminalId"].every(name => typeof kernel![name] === "string" && kernel![name] !== "")
    && Boolean(admission) && (admission!.state === "paired" || (admission!.state === "pairing" && typeof admission!.link === "string"))
}
