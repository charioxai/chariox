<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# chariox-device-interface

Device service v1: the wire format between a Chariox kernel and a device pack. A pack is a set of separate
programs (any language) that serve parts of a device over Unix sockets; the kernel finds them through manifests in
`/usr/lib/chariox/devices/*.json`. The protocol is described in `docs/DEVICE_SERVICE_V1.md`.

This package is licensed `MIT OR Apache-2.0` (see `LICENSE`; the full terms are in this package's
[`LICENSE-MIT`](./LICENSE-MIT) and [`LICENSE-APACHE`](./LICENSE-APACHE)), unlike the kernel. A pack program may use
it, or just speak the documented JSON, without becoming a work based on the kernel.

- `src/lib.rs`: envelope (`Request`, `Response`, `Event`, `Hello`), error codes, line framing.
- `src/services.rs`: service names, methods, capabilities and payload types; reserved names.
- `src/manifest.rs`: manifest parsing and checks.
- `src/server.rs`: a blocking server loop for pack programs written in Rust.
- `src/fake.rs`, `src/bin/chariox-fake-device-pack.rs`: a fake pack serving every service, for tests and drills
  on machines without the hardware.
- `schema/`: JSON Schema of the manifest and the message envelope.
- `fixtures/reference-phone.json`: a test copy of the OnePlus 6 device pack's manifest (the pack owns the real one);
  the kernel's tests check that it carries the values the kernel had built in.
