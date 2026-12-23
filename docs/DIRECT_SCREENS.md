<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Renew a direct browser session

A paired machine can accept signed renewals over an already admitted
WebRTC channel. It verifies the owner, account, realm, machine, screen key,
session subject, expiry and renewal sequence. A renewal cannot open a new
channel. The ordinary grant and handshake still govern admission.

## Operator setup

Supply the account service with an Ed25519 signing key in PEM format through
its secret manager. The machine needs only the public half, and gets it from
its account service with every relay grant. Nothing has to be set on the
machine. A machine that starts without the key asks for a new grant once, so
an updated or newly rented machine has it before the first screen connects.

An operator who wants to fix the key by hand can set
`CHARIOX_DIRECT_LEASE_PUBLIC_KEY` on the machine to the raw 32-byte public key
encoded as unpadded base64url. That value then replaces the one from the
account service. A missing or different key causes the machine to close the
channel on signed renewal, and the screen continues over the relay. After the
signing key changes, each machine follows with its next grant, at most an hour
later.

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

## Start a screen with the relay unavailable

For an account-paired machine, the operator can publish one reachable
HTTPS address for signalling. Set these variables on the machine.

| Variable | Value |
| --- | --- |
| `CHARIOX_DIRECT_SCREEN_URL` | Canonical HTTPS URL ending in `/direct/v1/signal`, with no query or fragment |
| `CHARIOX_DIRECT_SCREEN_PORT` | Unused TCP port for the machine's listener on IPv4 loopback |
| `CHARIOX_DIRECT_SCREEN_NETWORK` | `lan` (default) or `wan` for the first connection attempt |

Terminate TLS on the machine and forward only this path, including the
original Origin header, to the loopback listener. Allow POST and the
browser's OPTIONS preflight. Use a certificate trusted by the screen.
Keep the UI on a secure origin. Never serve it over plain HTTP on a LAN.

The machine advertises the route in authenticated account presence while
the listener is running. The account issuer must still be reachable. It
authorizes the target, issues a short-lived admission and returns the
machine public key. The screen sends a sealed offer directly to the
machine. The machine checks the paired origin, issuer, scope, expiry and
nonce before creating a WebRTC grant. Application traffic stays on the
encrypted data channel.

To check startup, stop only an isolated test relay **before** opening a new
screen. Verify that the HTTPS offer succeeds, a Room opens and no relay
socket is needed. Leave the issuer online. Confirm the screen still works
after renewal. Stop the test proxy and restore the relay to check fallback.
