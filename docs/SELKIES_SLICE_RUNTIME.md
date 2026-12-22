<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->
# Selkies slice runtime

## Pinned upstream inputs

`apps/kernel/slice-linux-docker/selkies.lock.json` is the source of truth for
Selkies and its native capture wheels. `fetch-selkies.mjs` verifies SHA-256
before exposing a download to the image build. It also verifies cached files
and refuses unknown architectures. Downloads stay outside the repository.

The selected Selkies revision is
[`3f87241fcd6abc44e205b22f6596e78ef4946670`](https://github.com/selkies-project/selkies/tree/3f87241fcd6abc44e205b22f6596e78ef4946670).
Its [upstream CI run](https://github.com/selkies-project/selkies/actions/runs/33318518640)
passed with pixelflux `6974a8c16a14dc0040d5ed937d633a6ceb4c926d` and pcmflux
`a8fac8d8ea89117a1c2480bdbefbb3b8b717d956`. The lock uses that same combination.
The newer Selkies `ca30aa9` revision failed CI and was not selected.

This is the unreleased WebSocket-first line. The last tagged Selkies release,
`v1.6.2`, uses the older GStreamer implementation and is not the implementation
described by the current WebSocket documentation. Do not replace these pins
with `main`, `latest`, or an unversioned PyPI install. The pinned Selkies code
requires capture package version 2.1.0, which is supplied by the commit-tagged
GitHub releases rather than PyPI's 2.0.0 packages.

The portable baseline uses Python 3.11 on Debian Bookworm, X11, WebSocket
transport, and software H.264. Both `amd64` and `arm64` capture wheels are
pinned. Hardware encoding and WebRTC are not required for this baseline.

The Dockerfile has a `selkies-build` target and a small `selkies-runtime`
target below the full Chariox slice. The build uses a digest-pinned Node image,
the checked-in npm lockfiles, and serial web builds. The runtime uses the
checked-in Python version and wheel-hash requirements for both architectures.
Pip rejects unlisted hashes and source-only dependency fallbacks. The locally
built Selkies wheel and SHA-verified capture wheels install offline without
dependency resolution, followed by `pip check`. Build inputs are bind-mounted
into the install layer, so the final
image does not retain wheel archives, npm dependencies, or source-build tools.
Runtime notices and the input pins live in `/usr/share/doc/chariox-selkies`.

Each download has a unique temporary file. Normal failures remove that file;
an uncatchable process or machine crash can leave it behind. Image builds put
downloads in a disposable build layer. Standalone fetches should use a
task-owned scratch directory and clean it after the run. The downloader does
not sweep another invocation's `.part` files, which may still be in use.

## Local packaging drill

Build the `selkies-runtime` target, then run `validate-selkies.py` inside it
using `/opt/chariox-selkies/bin/python`. Mount the script read-only and use an
unprivileged numeric user, `--network none`, `--init`, `--cpus 1`,
`--memory 768m --memory-swap 768m`, `--pids-limit 128`, and `--shm-size 128m`.
No ports need publishing. The test starts its own Xvfb display and streamer,
checks the packaged web assets and relative PWA manifest, receives a real
640x480 software H.264 keyframe over the public WebSocket endpoint, and checks
that TERM releases the HTTP listener and X11 socket. It removes its scratch
directory and owned processes even on failure.

For a negative control, set `CHARIOX_SLICE_SELKIES_BIN=/bin/false`; the drill
must exit unsuccessfully rather than treating an open display as a working
streamer. This is packaging coverage, not proof of browser decoding, relay
transport, multi-actor input, or production readiness. Those require the
later kernel and client drills.

## License inventory and distribution

Selkies, pixelflux, and pcmflux source files use MPL-2.0. That is not a complete
description of the bundled runtime:

- Selkies vendors Python-Xlib under LGPL-3.0.
- The official pixelflux wheels include x264 under GPL-2.0-or-later and FFmpeg
  shared libraries under LGPL-2.1-or-later.
- The pcmflux wheels include PulseAudio and other replaceable LGPL libraries,
  plus permissively licensed audio libraries.

The exact native dependency inventories are in
[pixelflux LICENSES.md](https://github.com/selkies-project/pixelflux/blob/6974a8c16a14dc0040d5ed937d633a6ceb4c926d/LICENSES.md)
and
[pcmflux LICENSES.md](https://github.com/selkies-project/pcmflux/blob/a8fac8d8ea89117a1c2480bdbefbb3b8b717d956/LICENSES.md).
The notices and licence texts of all of them are in `scripts/licensing/native/`
(`selkies.md`, `x264.md`, `ffmpeg.md`). The image has these files in
`/usr/share/doc/chariox-selkies/`, and `THIRD_PARTY_LICENSES.md` contains them.
When the lock changes, `node scripts/licensing/third-party.mjs` fails until the
texts name the new commits. `bundled_sources` in the lock names the exact x264
and FFmpeg sources inside the pinned pixelflux wheels.

Public rollout also requires the corresponding source of the distributed native
libraries, including x264. A green functional test is not evidence that this
distribution requirement is complete. No proprietary GPU driver is bundled or
required for software mode.

## Integration boundary

`docker/slice-selkies.py start|status|stop` owns one streamer process. It
serializes lifecycle commands, records PID plus process creation time, refuses
to signal a reused PID, and rotates its private control token on restart.
Startup checks HTTP health and verifies the private control credential before
reporting ready. Stop uses TERM, waits, and reports a forced stop as failure.
Fresh-start cleanup uses `stop --allow-forced`, which permits recovery after
confirmed forced termination. State-capture shutdown uses strict `stop` and
continues to report forced termination as a failure.
An empty viewer table denies anonymous input and video until the kernel
provisions a scoped viewer. Tokens never appear in status output.

State lives under `$XDG_RUNTIME_DIR/selkies` or the slice user's private
`/tmp/chariox-slice-<uid>/selkies` directory. The process record has mode 0600
and is removed on stop. The streamer binds container loopback only. This
private endpoint is not a directly published browser URL.

### Private viewer adapter

`/opt/chariox-selkies/bin/python /opt/chariox-slice/slice-selkies-stream.py`
provides the kernel's private stdin/stdout connection to the loopback streamer.
It provisions a random read-only token, confirms `AUTH_SUCCESS` with viewer role
and `MK_ACCESS,0`, then emits a `selkies-stdio-v1` ready record. Only H.264 video
packets and the pipeline-reset/video-start/video-stop signals leave the slice.
The token, master credential, server configuration, clipboard, audio, and device
messages do not enter the pipe. Error diagnostics never print token-bearing URLs.

The pipe uses bounded JSON lines. Output binary messages use `data_base64` and
are limited to 4 MiB before encoding. Input accepts only `control` with an exact
`START_VIDEO`, `STOP_VIDEO`, `REQUEST_KEYFRAME`, or uint16 `CLIENT_FRAME_ACK`
command, plus `renew` and `close`. No viewer settings, pointer, keyboard,
clipboard, or command execution pass this interface. Writes time out after two
seconds rather than accumulating an unbounded queue.

The adapter expires after `--lease-ms`, between 200 and 60000 milliseconds,
unless the kernel renews it. EOF, close, expiry, failure, and handled termination
close the private socket and revoke its token. An uncatchable crash leaves a
dead-owner entry that the next token-table update prunes. Tokens never leave the
slice. Token-table updates share the lifecycle
lock, preserve other live viewers, discard dead-owner entries, and check the
streamer PID plus creation time. Cleanup from an old generation cannot revoke
a replacement streamer's viewers. The private adapter admits at most eight
concurrent connections; this is an upper bound, not a claim that every machine
has capacity for eight. Kernel admission must apply the host's resource budget.

Run `validate-selkies-stream.py` in the `selkies-runtime` image with
`CHARIOX_TEST_SELKIES_ROOT=/opt/chariox-slice` to test the packaged adapter. It
checks actual software H.264, simultaneous viewers, lease expiry/renewal,
forbidden input rejection, dead-owner cleanup, streamer-generation isolation,
stalled-reader termination, and complete records when closing during a frame.
Use the same unprivileged, network-disabled limits as the packaging drill.

This private pipe is not itself public viewer admission. Protocol v293 connects
it to kernel-owned Room admission and the encrypted relay display channel. The
home authorizes the Room, attachment owner, placement, slice state, backend, and
viewer key; the bound worker verifies the authenticated home binding before it
launches the pipe. Released Web/TUI clients must still decode or launch the
result and pass their full product validation before enabling Selkies viewing.

### Encrypted kernel adapter

`transport/selkies_stream.rs` connects a kernel-selected private adapter process
to `SecureDisplayChannel`. It verifies the ready protocol and read-only flag,
limits JSON records before allocation, checks video and text records, and sends
only encrypted display fragments to its caller. Each channel accepts at most
16 queued fragments; writes time out after two seconds. No video enters the
terminal event log. Viewer messages can request video or acknowledge frames,
but cannot renew their own viewing permission or send keyboard, mouse, settings,
or clipboard input.

The caller retains Room authorization and supplies a monotonic viewing deadline.
The one-time relay target expires after 60 seconds if it is not opened. Once
claimed, the live WebSocket receives a separate short lease that only the worker
kernel renews; a viewer cannot extend it. Viewer close, relay loss, revocation,
expiry, or loss of the kernel-owned channel cancels blocked I/O too. Cleanup
closes private stdin, drains output, and reaps the owned process within a bounded
wait. This module does not accept a command or target from a viewer.

The ignored `transport::selkies_stream` tests use an explicitly selected local
image and Docker context. Run them serially with `--ignored --test-threads=1`.
They receive real Xvfb H.264 through the kernel adapter and a real local relay's
WebSocket display route, send an encrypted stop command back, reject encrypted
keyboard input, and prove kernel permission expiry, renewal, and revocation.
They create and remove one bounded desktop container per test. Separate public
home-relay-worker tests exercise Room admission, key binding, worker binding,
single-use registration, fresh-stream reconnect, denial paths, and bounded
cleanup with a deterministic adapter. Neither suite is evidence that released
Web video decoding is already connected.

`slice-screen.sh` defaults an omitted `CHARIOX_SLICE_VIEWER_BACKEND` to
`selkies`. `novnc` explicitly selects the rollback launcher. New headed slices
use Selkies while durable slices retain their recorded endpoint kind; noVNC is
kept for the acceptance and rollback window rather than selected implicitly.
A selected Selkies failure never falls back silently. Browser tools do not
require a healthy viewer process.

Run `pnpm --filter @chariox/cli run slice:display-default-drill` for the focused,
non-live protocol/client/runtime-default check. A kernel durable-event replay
regression reconstructs a historical headed noVNC record and verifies later
runtime routing remains keyed by its recorded endpoint kind.

The `slice-runtime-deps` image target contains the real browser and desktop
dependencies without building provider CLIs or the Rust kernel. Run
`validate-slice-viewer.py` inside it to exercise the actual desktop launcher,
streamer crash with continuing Browser tools/screenshots, viewer-retry recovery,
Chromium crash with a live streamer, restoration of a known-good browser-profile
checkpoint, failed startup, explicit noVNC rollback, and final listener cleanup.
`pnpm --filter @chariox/cli run slice:display-fault-drill` runs the current
checkout's display sources over an existing slice image in a read-only,
network-disabled container capped at one CPU, 1 GiB memory and 256 processes.
It records before/during/after resource samples and cleanup evidence outside the
repository. The runtime resilience matrix includes the same drill only with
`--include-slices`; no image or kernel build is implicit. The full kernel image,
released clients, and complete local and managed-machine product paths still
need their separate end-to-end validation.

The slice owns Selkies as a display process. The kernel retains Room, actor,
input-ownership, and action authority. The relay forwards scoped display
traffic without decoding it. Selkies command execution, independent file
transfer, and remote device forwarding stay disabled unless a reviewed kernel
capability explicitly enables them. noVNC remains an explicit rollback choice
during validation, not a silent fallback after a Selkies failure.
