<!-- SPDX-License-Identifier: AGPL-3.0-only -->
# Account relay verification

A relay can admit clients and machines using short-lived grants from an account
service. The account service keeps its Ed25519 signing key. The relay needs the
public key and an explicit policy. A standalone installation can continue to
use its home machine as the issuer instead.

| Relay setting | Value supplied by the operator |
| --- | --- |
| `CHARIOX_RELAY_SCOPED_ISSUER` | Exact issuer identifier from the account service |
| `CHARIOX_RELAY_ISSUER_PUBLIC_KEYS` | Comma-separated Ed25519 public keys. Each is the unpadded base64url encoding of the 32 public bytes, the JWK `x` field. |
| `CHARIOX_RELAY_PUBLIC_URL` | Canonical external WSS address including the path, for example `wss://relay.example.test/ws`. Plain WS is limited to loopback tests. |
| `CHARIOX_RELAY_ALLOWED_REALMS` | Comma-separated account realm IDs. Restrict a personal relay to its own realm. A service accepting all realms from this issuer can explicitly set `*`. |

Obtain the public keys and issuer ID through a trusted operator channel.
Keep a single external URL across the account service and relay, including
any path exposed by a TLS proxy. Keep the listener private behind that proxy.
Changing the destination changes which grants the relay accepts. Configure
these four settings together. Leave open access, shared admission tokens and
home issuer keys unset on an account relay. Hosted usage reporting and
revocation synchronization have their own service credentials. Those credentials
are unnecessary for verifying signed grants and stay with the hosted service.

The grant uses EdDSA with a key ID equal to the first eight bytes of SHA-256
over the raw public key in lowercase hexadecimal. Verification checks the
signature, issuer, audience, realm, timing and requested operation. The
existing machine pairing and payload encryption remain in effect. During
rotation install both public keys first, switch issuance, then remove the
previous public key after the last grant expires. Restart each verifier when
its configuration changes.

This describes admission only. Configuring a relay does not change the
account's selected route. Select the same address in the account service
before attempting to use the relay.
