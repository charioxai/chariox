// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { DirectSignal } from "./browser-kernel-direct-signal.js"

export type BrowserLeaseCredentials = {
  readonly relayToken: string
  readonly directLease?: string
  readonly directSignal?: DirectSignal
}

export interface LocalLeaseIssuer {
  /** A token for the same-machine connection to a kernel, bound to this client's relay key. */
  localLease(target: { readonly daemonId?: string }, publicKeyThumbprint: string): Promise<BrowserLeaseCredentials>
}
