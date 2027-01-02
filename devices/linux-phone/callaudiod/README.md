<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Patched `callaudiod` 0.1.10 for Linux phones

`callaudiod 0.1.10` (`src/cad-pulse.c`) loses the sound card whenever PipeWire/WirePlumber removes and re-creates the ALSA card with a new index (for example, when a kiosk `logind` seat session closes and reopens, or when WirePlumber restarts while `pipewire-pulse` stays up):

1. `changed_cb()` clears `sink_id` and `source_id` on `REMOVE`, but ignores `PA_SUBSCRIPTION_EVENT_CARD | REMOVE`. `card_id` stays pinned to the deleted index, so the new card (`CARD | NEW`) and its sink/source (`info->card != self->card_id`) are ignored forever.
2. On the next `SelectMode()` call, `set_card_profile()` receives `eol = -1` (`PA_ERR_NOENTITY`) and returns without calling `operation_complete_cb`, hanging the D-Bus call until the caller times out.

## Patch

`patches/0001-cad-pulse-handle-card-removal-and-always-complete-ops.patch` (GPL-3.0-or-later) fixes both causes directly in `src/cad-pulse.c`:

- Handles `PA_SUBSCRIPTION_EVENT_CARD | REMOVE` by clearing tracked card/sink/source/port state and scheduling a coalesced re-enumeration (`init_pulseaudio_objects`), so a replacement card with any new index is adopted in either event order (`REMOVE` then `NEW`, or `NEW` then `REMOVE`).
- Re-scans card sinks/sources when a tracked sink or source is removed while the card is still present (covering `NEW`-before-`REMOVE` ordering on profile switches).
- Refcounts `CadPulseOperation` and guarantees `set_card_profile`, `set_output_port`, `cad_pulse_select_mode`, `cad_pulse_enable_speaker`, and `cad_pulse_mute_mic` always complete every D-Bus request (returning `false` immediately when the card is absent or PulseAudio reports an error).
- Guards `info->active_port` and `info->active_profile2` against `NULL` and initializes `card_id`/`sink_id`/`source_id` to `-1`.

## Build, install, and way back

Build a self-contained kit from the pinned tarball (`callaudiod.lock.json`):

```sh
devices/linux-phone/callaudiod/build-callaudiod.sh --output /tmp/callaudiod-kit [--tarball CACHE.tar.gz] [--cross-file FILE]
```

Install on the phone (as root; never modifies Debian's `/usr/bin/callaudiod` or `/usr/share/dbus-1/services/`):

```sh
/tmp/callaudiod-kit/install-callaudiod.sh install
/tmp/callaudiod-kit/install-callaudiod.sh check
```

`install` places the binary at `/usr/local/libexec/chariox/callaudiod` and writes `/usr/local/share/dbus-1/services/org.mobian_project.CallAudio.service` (which D-Bus searches ahead of `/usr/share/dbus-1/services/` and `apt upgrade` never overwrites).

Way back (no network or external files needed):

```sh
/var/lib/chariox-callaudiod/kit/install-callaudiod.sh undo
```

`undo` removes the `/usr/local` service override and binary and stops the running `callaudiod` by verified PID when no call is active, so D-Bus immediately activates the untouched distribution `/usr/bin/callaudiod`.

## Proof

`test/test-callaudiod-standin.sh` runs an end-to-end RED-then-GREEN proof on a Linux machine with a real stand-in ALSA card (`snd-dummy` + UCM2 `HiFi` / `Voice Call` profiles with `Earpiece`, `Speaker`, and `Mic`), real `pipewire`, `pipewire-pulse`, `wireplumber`, and `dbus-daemon`, plus a D-Bus activation override/undo test for `install-callaudiod.sh`.
