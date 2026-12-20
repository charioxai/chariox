// SPDX-License-Identifier: MIT OR Apache-2.0
export interface LocalLeaseIssuer {
  /** A token for the same-machine connection to a kernel, bound to this client's relay key. */
  localLease(target: { readonly daemonId?: string }, publicKeyThumbprint: string): Promise<{ readonly relayToken: string }>
}
