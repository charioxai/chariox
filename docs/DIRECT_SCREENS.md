<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Renew a direct browser session

A paired machine can accept signed renewals over an already admitted
WebRTC channel. It verifies the owner, account, realm, machine, screen key,
session subject, expiry and renewal sequence. A renewal cannot open a new
channel. The ordinary grant and handshake still govern admission.

## Operator setup

Use the same Ed25519 issuer for the account service and its enrolled
machines. Supply the issuer with its signing key in PEM format through
its secret manager. Set `CHARIOX_DIRECT_LEASE_PUBLIC_KEY` on each receiving
machine to the corresponding raw 32-byte public key encoded as unpadded
base64url. Provision the verifier before enabling issuance. Keep the
signing key on the issuer. A missing or mismatched verifier causes the
machine to close the channel on signed renewal.

The client requests a fresh signed lease over the issuer's authenticated
HTTPS connection and sends it through the existing direct channel. The
machine reports presence over HTTP while at least one authorized screen
is connected, even if the relay goes away. The issuer must remain reachable
for account renewals. The five-minute lifetime bounds operation after
the last successful renewal. Removing the local account pairing also
invalidates existing sessions.

## Check the connection

1. Open a paired screen from its secure origin. Verify a direct data channel
   with increasing traffic and a working Room.
2. In an isolated deployment stop the test relay while leaving the issuer
   and direct channel available. Continue using the same Room past the
   initial 30 seconds and a second renewal interval. Check that the renewal
   uses the existing channel and does not open a relay socket.
3. Remove the test pairing and verify that the channel closes. Repeating
   an old renewal must never reopen that channel.
