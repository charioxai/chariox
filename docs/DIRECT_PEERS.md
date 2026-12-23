<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Connect two paired machines without a relay

Use two ordinary machines you administer. Each needs a reachable TCP address
for signalling and UDP connectivity for WebRTC. The first attempt uses
host ICE candidates on a LAN, a routed private network or reachable public
addresses. It does not open a browser endpoint or serve a UI.

## Pair offline

Stop both kernels before provisioning. Run the commands under the same user,
home and port settings each kernel uses normally. On each machine, export
its public identity to a new file.

```sh
chariox-kernel --export-direct-identity public.json
```

Transfer each public file to the other machine as `peer.json` over a trusted,
authenticated path. The file contains just the machine ID, kernel ID and public
key. Verify the source before granting access. Never copy a state directory.
On each machine, explicitly approve the other machine.

```sh
chariox-kernel --approve-direct-peer peer.json
```

Keep the peer ID printed by the command. Approval binds the peer ID to its
key and records the local machine pairing together. A conflicting key, a
second name for a known key or an existing directory-managed registration
stops approval. Repeating approval for an unchanged pair is safe.

## Start the connection

Set these variables for each kernel process before starting it.

| Variable | Value |
| --- | --- |
| `CHARIOX_DIRECT_LISTEN` | A local IP address and nonzero TCP port, for example `192.0.2.10:43125`. Choose a reachable interface. Omit to disable incoming signalling. |
| `CHARIOX_DIRECT_PEERS` | Comma-separated `kernel-id=ip:port` entries using each peer ID and its listening address. Use brackets around IPv6 addresses. |

Configure both directions so either machine can initiate work. Select the
worker by its exact kernel ID. Leave direct UDP enabled. The addresses only
select where to dial. They confer no access rights.

## Reachability across networks

For NAT discovery, set `CHARIOX_DIRECT_STUN` to a trusted STUN server's
IP address and UDP port on each machine. For example, a test deployment
could use `192.0.2.12:3478`. A configured relay host also supplies a default
STUN address. A working host route skips discovery entirely.

If an authenticated exchange succeeds but the data channel cannot open,
the machines try a fresh offer with STUN. Only the last attempt may allocate
TURN using available ICE settings with valid credentials. A machine without
TURN settings cannot use that path. Neither discovery service replaces the
reachable TCP signalling endpoint. The account relay can carry work if
direct connection fails. A later direct upgrade does not resubmit requests.

A TCP exchange carries one sealed offer and one sealed answer. Each is a
two-byte big-endian length followed by up to 16 KiB of encrypted JSON. The
offer binds the peer protocol, sender, target, ICE phase, SDP, nonce and ten-second
expiry. The receiver checks the pin and approved pairing before allocating
a WebRTC session. The answer binds the offer nonce and the target. Mutual
proof on the data channel precedes runtime messages. No provider account
list or relay credential is included in the worker announcement.

Local pairing remains in effect without periodic relay authorization.
Use **Forget machine** to revoke it. Each end rechecks its pairing every
second and closes a session if its grant changes. An independently authorized
relay path can still carry requests if the direct route is unavailable.
