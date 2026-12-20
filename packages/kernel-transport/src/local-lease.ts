// SPDX-License-Identifier: MIT OR Apache-2.0
export type BrowserLeaseCredentials = { readonly relayToken: string; readonly directLease?: string }

export interface LocalLeaseIssuer {
  /** A token for the same-machine connection to a kernel, bound to this client's relay key. */
  localLease(target: { readonly daemonId?: string }, publicKeyThumbprint: string): Promise<BrowserLeaseCredentials>
}
