# Kernel-to-Kernel Direct Transport Design

Status: Design & implementation spec for `transport/direct-r2` (Step 5).

## 1. Goal

Home ↔ worker kernel traffic — **leased agents** (`DaemonPeerRequest`, `DaemonPeerResponse`, `DaemonPeerEvent`), **Files copies** (`StartFileTransfer`, `GetFileTransfer`, `CancelFileTransfer`, `FileSliceRead`, `WriteLeasedAgentFile`, `StatMachinePath`, `ListMachineDirectory`, `ReadMachineFile`, etc.), and the **Room display tunnel** (`RoomSharedDisplay` and peer display tunnel traffic) — automatically uses the fastest working path:

1. Same machine
2. LAN (IPv4 / IPv6)
3. Public internet / NAT traversal (STUN server-reflexive, UPnP IGD / NAT-PMP / PCP port mapping, IPv6)
4. TURN over UDP on the Chariox relay (port 3478, end-to-end DTLS)
5. WebSocket relay (last resort when UDP is blocked or faster than direct/TURN)

Path selection is automatic, graded by measured RTT (not mere reachability), re-checked during the session, and completely invisible to the user (no label, notice, setting, or tooltip). The relay remains transport-only and never sees content.

## 2. Authentication, Keys, and Leases

### 2.1 Relay-Authenticated Signaling
Direct negotiation rides the existing end-to-end encrypted kernel-to-kernel relay channel (`RelayEnvelope::DaemonPeerRequest` / `DaemonPeerResponse`), using the kernels' pinned P-256 relay identity keys (`relay_crypto::encrypt_payload_for_peer`) and the relay's verified `RelayCallerIdentity` (same realm, verified kernel/machine subject and public-key thumbprint):

- `RelayPeerRequest::PeerDirectConnect { offer: String }`
  -> `RelayPeerResponse::PeerDirectConnectIssued { answer: String, grant: String, kernel_id: String, endpoint_epoch: String, expires_at_ms: u64, expires_in_ms: u64 }`
- `RelayPeerRequest::PeerDirectRenew { grant: String, sequence: u64 }`
  -> `RelayPeerResponse::PeerDirectLeaseRenewed { expires_at_ms: u64, expires_in_ms: u64, next_sequence: u64 }`

Because the SDP offer and answer travel inside end-to-end encrypted peer envelopes, both kernels' DTLS fingerprints are authenticated by their pinned kernel keys. The relay never sees SDP payloads, grants, or application data.

### 2.2 In-Band Mutual Kernel-Key Proof
When the ordered WebRTC DataChannel (`"chariox-peer"`) opens, the kernels perform the same mutual key-proof handshake used by browser/CLI direct carriers before admitting any peer traffic:

1. Responder sends `{"kind":"peer_challenge","kernel_id":<responder_id>,"endpoint_epoch":<epoch>,"challenge":<32B random>}`.
2. Initiator encrypts `{"grant","challenge","kernel_id","endpoint_epoch"}` from `initiator_private_key` to `responder_public_key` and sends `{"kind":"peer_connect","proof":<EncryptedRelayPayload>}`.
3. Responder atomically removes and redeems the single-use `grant`, checking that:
   - the grant has not expired,
   - the decrypted sender key matches the initiator's pinned `public_key_thumbprint` bound into the grant,
   - `challenge`, `kernel_id`, and `endpoint_epoch` match, and
   - the responder's pairing/realm authority has not changed.
4. Responder encrypts `{"grant","challenge"}` from `responder_private_key` to `initiator_public_key` and replies `{"kind":"peer_connected","daemon_public_key":<responder_pub>,"proof":<EncryptedRelayPayload>}`.
5. Initiator verifies `daemon_public_key == expected_public_key`, decrypts `proof`, and checks `grant` and `challenge`.

An impostor on the same LAN or NAT cannot impersonate a kernel because it lacks the pinned kernel private key needed to decrypt the grant or forge the reciprocal proof.

### 2.3 Short Leases and Renewal Over Relay Only
- Every direct peer grant has a 30-second lifetime (`GRANT_TTL_MS = 30_000`), bounded by the admitting relay identity's expiry.
- Every 20 seconds (10 seconds before expiry), the initiator sends `RelayPeerRequest::PeerDirectRenew { grant, sequence }` **over the WebSocket relay** with a strictly increasing one-use `sequence` starting at 1.
- Direct channels can never renew their own leases. If the relay revokes either kernel, rotates keys, or changes realms, renewal fails and the direct peer session closes immediately before lease expiry.
- Measuring the round-trip time of `PeerDirectRenew` over the relay provides a zero-extra-connection fresh relay RTT sample for ongoing speed comparison.

## 3. Wire Framing and Fit With `relay_peer`

### 3.1 DataChannel Framing (Shared With Local 917 / 926)
Binary DataChannel messages use the existing 1-byte kind prefix:
- `0` (`FRAME_LAST`): final UTF-8 JSON fragment (up to 16 KiB)
- `1` (`FRAME_MORE`): non-final UTF-8 JSON fragment (up to 16 KiB)
- `2` (`FRAME_PING`): liveness / RTT probe (queued ahead of bulk data via `push_front`)
- `3` (`FRAME_PONG`): immediate reply to `FRAME_PING` (queued ahead of bulk data via `push_front`)

Liveness contract: 1 s keepalive interval, 2.5 s initiator silence timeout, 3 s responder silence timeout (counting SCTP buffer drainage as liveness under saturation, matching local 926).

### 3.2 Peer Direct Envelopes
Once admitted, the single bidirectional DataChannel between Kernel A and Kernel B carries:
- `PeerDirectEnvelope::Request { request_id: String, encrypted_request: EncryptedRelayPayload }`
- `PeerDirectEnvelope::Response { request_id: String, encrypted_response: Option<EncryptedRelayPayload>, error: Option<RelayError> }`
- `PeerDirectEnvelope::Event { encrypted_event: EncryptedRelayPayload }`
- `PeerDirectEnvelope::Ping { seq: u64 }` / `PeerDirectEnvelope::Pong { seq: u64 }` (optional RTT correlation alongside binary `FRAME_PING`/`FRAME_PONG`)

Every `Request`, `Response`, and `Event` keeps its exact end-to-end `EncryptedRelayPayload` and enters the existing `handle_daemon_peer_request`, `handle_daemon_peer_event`, and `pending_peer_requests` pipelines with the admitted `RelayCallerIdentity` from the grant/renewal. This guarantees:
- **Leased agents** (`CreateExecutionLease`, `SubmitLeasedPrompt`, `CompleteLeasedPrompt`, `LeaseProjectionEvent`, etc.) use one authorization path with zero forked runtime logic.
- **Files copies** (`StartFileTransfer`, `FileSliceRead`, `WriteLeasedAgentFile`, `StatMachinePath`, `ListMachineDirectory`, `ReadMachineFile`) automatically gain direct LAN/NAT/TURN throughput because they are `RelayPeerRequest` variants.
- **Room display tunnel** (`RoomSharedDisplay` peer commands and peer-forwarded display frames) uses the direct peer channel without modifying Selkies-owned `display_*.rs` files.

### 3.3 Integration Point in `relay_client`
- New module tree `apps/kernel/src/transport/relay_client/peer_direct/` (`mod.rs`, `rtc.rs`, `admission.rs`, `session.rs`, `speed.rs`):
  - Owned by `RelayClientState` / `connector`, sharing the kernel's `RtcEndpoint` UDP sockets (and Step 6B port mappings + Step 6C TURN candidates).
  - Outbound `peer_client.rs` (`enqueue_peer_request_to_known_kernel_via_relay_authorized`):
    - Signaling requests (`PeerDirectConnect`, `PeerDirectRenew`) ALWAYS go over the WebSocket relay.
    - All other peer requests check `peer_direct.try_send_request(...)`: if a live, speed-approved direct session exists for `(expected_kernel_id, target_public_key)`, send directly and await the same `pending_peer_requests` oneshot; if direct fails mid-send, transparently fall back to the relay `outgoing_tx`.
    - If no direct session exists and cooldown has elapsed, kick off background `establish_direct_peer(...)` without delaying the current relay request.
  - Outbound `peer_events.rs` (`pump_leased_projection_events`):
    - Try `peer_direct.try_send_event(...)`; if unavailable or demoted by speed policy, emit `RelayEnvelope::DaemonPeerEvent` over the relay `outgoing_tx`.

## 4. Speed-Based Selection & Make-Before-Break Switching

1. **Initial promotion (`Relay -> Direct`)**:
   - The first peer request never blocks on direct setup; it runs on the relay immediately while direct negotiates in the background.
   - Once the direct channel completes mutual key proof, the initiator runs 3 quick RTT probes on the direct channel (`direct_rtt_ms` = median) and compares against the relay RTT observed on the `PeerDirectConnect` exchange (`relay_rtt_ms`).
   - Direct is activated only when `direct_rtt_ms <= relay_rtt_ms + 5 ms`. Otherwise the direct channel stays inactive / closes and re-checks after cooldown.
2. **Ongoing re-check (`Direct <-> Relay`)**:
   - While active, direct RTT is tracked continuously via ping/pong (EWMA over recent samples); relay RTT is refreshed on every 20 s `PeerDirectRenew` round-trip (and immediately if direct RTT jumps by `> 25 ms` above baseline).
   - If `direct_rtt_ms > relay_rtt_ms * 1.25 + 15 ms` for 2 consecutive checks, routing flips back to the relay (make-before-break: the relay socket is already connected, so zero frames are dropped).
   - While on relay due to slow direct, a background probe re-checks every 15 s (or on network interface change) and promotes back to direct once `direct_rtt_ms <= relay_rtt_ms + 5 ms`.

## 5. Protocol Impact

Per `AGENTS.md` Protocol Change Rule:
1. Add `PeerDirectConnect` and `PeerDirectRenew` to `RelayPeerRequest` and `PeerDirectConnectIssued` and `PeerDirectLeaseRenewed` to `RelayPeerResponse` in `apps/kernel/src/transport/relay_peer.rs`.
2. Bump `LOCAL_DAEMON_PROTOCOL_VERSION` and `RELAY_PEER_PROTOCOL_VERSION` together (provisional version during branch work, restamped in one final commit before landing).
3. Regenerate version pins (`pnpm protocol:generate`) and protocol shape hashes (`pnpm protocol:rehash`).
4. Cover with focused unit tests + live netns validation cells `TR-K2K-AGENT`, `TR-K2K-FILES`, `TR-K2K-DISPLAY`, and `TR-K2K-FALLBACK`.

## 6. Validation Cells

| Cell | Scenario | Passes When | Dimensions |
| --- | --- | --- | --- |
| `TR-K2K-AGENT` | Home ↔ worker leased agent prompts & events over K2K direct | Direct WebRTC channel admitted with mutual kernel-key proof; active turn relay bytes ~0; lease renews over relay. | `same-machine`, `direct-lan`, `direct-nat`, `hosted-wss-shaped-8mbit-60ms` |
| `TR-K2K-FILES` | Multi-MiB cross-kernel Files copy over K2K direct | SHA-256 byte-exact copy over direct K2K channel with near-zero relay payload bytes. | `direct-lan`, `direct-nat`, `hosted-wss-shaped-8mbit-60ms` |
| `TR-K2K-DISPLAY` | Room display tunnel (`RoomSharedDisplay`) over K2K direct | Display commands/frames route over direct K2K channel without editing Selkies-owned `display_*.rs`. | `direct-lan@DPR1/DPR2`, `hosted-wss-shaped-8mbit-60ms@DPR1/DPR2` |
| `TR-K2K-FALLBACK` | Drop & restore UDP mid-session during agent/file/display traffic | Clean fallback to relay with zero lost lease or corrupted transfer; automatic return to direct when UDP recovers. | `direct-lan`, `direct-nat`, `hosted-wss-shaped-8mbit-60ms` |
