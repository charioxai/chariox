<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->
# Generic Linux-phone files

The parts of a Chariox phone that work on any Linux phone with the standard mobile stack (ModemManager,
NetworkManager, phoc, squeekboard, logind, PipeWire). A device pack builds a phone image from `bundle/` and
`lockdown.sh` at a pinned commit of this repository and adds its own device files (see `docs/DEVICE_SERVICE_V1.md`).

- `lockdown.sh` and `bundle/lockdown/`: the full-screen kiosk session (phoc + squeekboard + Chromium), its lock screen,
  proximity and Wi-Fi helpers, and the squeekboard layouts (GPL-3.0-or-later, see `THIRD_PARTY_NOTICES.md`).
- `bundle/network/`: link watch, cellular failsafe, timezone, resolver fallback, NetworkManager connectivity check
  and mobile data.
- `bundle/app/`, `bundle/camera/`, `bundle/polkit/`: the app unit, camera group access and the device polkit rules.
- `callaudiod/`: pinned `callaudiod 0.1.10` patch (GPL-3.0-or-later), build kit, D-Bus override install/undo script,
  and stand-in sound card proof.
- `test/`: host and container tests of these files.

A device pack supplies the files that differ per device, among them `phoc.ini` and `sshd-dev.conf` (which
`lockdown.sh` expects next to the generic kiosk files), provisioning and update. Some container tests in `test/` read
the pack's provisioning script and run only on the tree a pack builds its image from (this directory with the pack
over it).
