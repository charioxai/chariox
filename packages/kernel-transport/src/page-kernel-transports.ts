// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// early and mounted clients share the same relay identity and local carrier.
import type { LocalLeaseIssuer } from "./local-lease.js"
import { BrowserKernelLocalDirect } from "./browser-kernel-local-direct.js"
import { BrowserRoomDisplayClient } from "./browser-room-display-client.js"
import { loadBrowserRelayIdentity, loadTargetBrowserRelayIdentity, replaceRevokedBrowserRelayIdentity, type BrowserRelayKeyStore } from "./browser-relay-identity.js"

export function createPageKernelTransports(
  relayAccess: LocalLeaseIssuer,
  store: BrowserRelayKeyStore | null,
  environment: Partial<ConstructorParameters<typeof BrowserKernelLocalDirect>[0]> = {},
) {
  const display = new BrowserRoomDisplayClient({
    relayIdentity: () => loadBrowserRelayIdentity(store),
    targetRelayIdentity: target => loadTargetBrowserRelayIdentity(store, target),
    replaceRevokedRelayIdentity: (revoked, target) => replaceRevokedBrowserRelayIdentity(store, revoked, target),
  })
  const localDirect = new BrowserKernelLocalDirect({
    bindingKeypair: target => display.runtimeRelayKeypair(target),
    requestLease: async target => relayAccess.localLease(
      { daemonId: target.daemon_id ?? undefined },
      (await display.binding(target.daemon_id)).publicKeyThumbprint,
    ),
    ...environment,
  })
  return { display, localDirect }
}
