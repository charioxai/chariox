# Call audio for the OnePlus 6 (Mobian, sdm845, q6voice)

Lets the Chariox kernel on the phone hear the far end of a cellular call and speak into it, with the phone's own
microphone cut. Cellular call audio on this phone never passes the application processor: the modem talks to the
audio DSP and the DSP to the codec. The DSP can copy the call to three pseudo ports and mix audio from one of them
into the call (Android uses this for call recording and in-call music). The mainline-based Mobian kernel has no
driver for it; the patches here add it.

## License

The files in `patches/` are changes to the Linux kernel and are licensed under the **GNU General Public License,
version 2** (GPL-2.0-only), the license of the kernel files they change, not under this repository's MIT license.
The modules built from them are GPL-2.0 as well. The scripts and the test in this directory are MIT, like the rest
of the repository.

## What is here

| Path | What |
| --- | --- |
| `patches/` | `git format-patch` series on Mobian's kernel `salsa.debian.org/Mobian-team/devices/kernels/qcom-linux`, tag `mobian/sdm845-6.12.49-1`, with its `debian/patches/series` applied. |
| `build-modules.sh`, `gen-symvers.py` | Builds the 11 sound modules natively on the phone, for exactly the kernel it runs. `Module.symvers` is rebuilt from the CRCs in the stock modules (the matching headers package is no longer published). |
| `call-audio-modules.sh` | On the phone: `status`, `install DIR`, `remove`. Both changes take effect at the next start. |
| `test/` | `call-test.sh` drives a live call test of the modules alone (no kernel): it records the caller, plays prompts and the caller's own voice back, and prints PASS/FAIL per probe. `--dry-run` needs no call. |

Built modules are never committed: `build-modules.sh` writes them, `../pack-bundle.sh` puts them in the phone image
under `lib/chariox/call-audio/`, and `../provision-phone.sh` installs them.

## The patches

1. `soc: qcom: apr: keep a service registered when its driver is unbound`: a fix in the kernel IMAGE (apr.c is
   built in). `rmmod` + `insmod` of q6afe/q6asm/q6adm/q6cvs leaves every DSP reply dropped ("APR: service is not
   registered") until a restart. Not part of the module build: the modules load at boot, which the bug does not
   affect.
2. `ASoC: qdsp6: add the AFE pseudo ports of a voice call`: `VOICE_RECORD_RX` 0x8003 (what the far end says),
   `VOICE_RECORD_TX` 0x8004 (what is sent to the far end), `VOICE_PLAYBACK_TX` 0x8005 (audio mixed into the
   uplink), their DAIs and the q6routing controls `MultiMediaN Mixer VOICE_RECORD_RX|TX` and
   `VOICE_PLAYBACK_TX Audio Mixer MultiMediaN`.
3. `ASoC: qdsp6: q6cvs: attach to the voice stream, record and play in a call`: passive control session on the
   modem's voice stream, `VSS_IRECORD_CMD_START/STOP`, `VSS_IPLAYBACK_CMD_START/STOP`.
4. `ASoC: qdsp6: q6voice: in-call record and in-call playback`: the switches
   `VoiceMMode1 Incall Record Downlink Switch`, `... Record Uplink Switch`, `... Incall Playback Switch`, kept
   across calls and applied whenever a call runs.
5. `ASoC: qcom: sdm845: add the back ends of the voice call pseudo ports`: the card adds the three back end links
   itself, so no device tree or boot image change is needed.
6. `ASoC: qdsp6: q6afe: restart a port the DSP still runs`: a fix of the stock driver. When two sound servers
   probe the card at once (the greeter's and the kernel owner's, whose user manager runs from boot because the
   kernel needs lingering), the DSP is left running SLIMBUS_2_TX (0x4005, headset microphone) without the driver
   knowing. Every later start then fails with ADSP_EALREADY ("cmd = 0x100e5 returned error = 0x9"), PipeWire drops
   the whole HiFi verb because its headset microphone cannot be opened, the card loses its Speaker port, the
   ringtone has no loudspeaker, and callaudiod finds no card it can drive ("lacks speaker and/or earpiece port"), so
   every SelectMode and MuteMic answers false. Seen on stock modules too, from the first boot with lingering on;
   the boot before it had the HiFi profile all day. The patch stops such a port and starts it again.

The proven live call (2026-12-11) ran modules built from 0002-0005 plus a DEBUG patch (q6cvs module parameters for
other record/playback ports, defaults equal to the code here, and a log line per start command). That patch is not
part of the series, and 0006 is new, so `q6cvs.ko` and `q6afe.ko` differ from the proven build: the next boot (cell
2) and the next live call prove this set again.

## How the kernel uses them

`apps/kernel/src/calls/dsp_bridge.rs`. When the kernel's calls service answers or places a call it asks
callaudiod for call mode (`SelectMode 1`), saves the mixer, turns on the three in-call switches, connects
MultiMedia6 to `VOICE_RECORD_RX` (`hw:0,5`, what the caller says), MultiMedia5 to `VOICE_RECORD_TX` (`hw:0,4`, the
uplink, for echo checks) and MultiMedia4 to `VOICE_PLAYBACK_TX` (`hw:0,3`, what the caller hears), and cuts the
microphone at the codec (`CDC_IF TX7 MUX` = `ZERO`; the "Voice Call" verb sets `DEC7`). q6routing keeps one back
end per front end, so routes of other back ends on those three front ends are disconnected first and connected
again after the call. At hang-up it puts every control back, checks that the mixer equals the saved one, and asks
callaudiod for normal mode (`SelectMode 0`). The bridge's own audio does not need callaudiod: when it refuses or
does not answer, the call goes on, the refusal is logged and shown on the call (`call_audio_mode` =
`audio_mode_refused` with the reason), and a person who takes over may not have the earpiece routes. The DSP resamples: the ports run at 48 kHz, the PCMs at 8, 16 or
48 kHz.

## Install and remove (on the phone, as root)

```sh
call-audio-modules.sh install <dir from build-modules.sh>   # then restart the phone
call-audio-modules.sh remove                                # then restart the phone: stock again
```

`install` copies the modules to `/lib/modules/<release>/updates/chariox-call-audio/` and runs `depmod`. The stock
modules are not touched; no initramfs or boot image is rebuilt. It refuses, and changes nothing, when the modules
were not built for exactly the running kernel (release, `uname -v` build and vermagic), and says which kernel they
need. A Mobian kernel upgrade keeps the name `6.12-sdm845` but changes the symbol CRCs, so `install` also adds
`/etc/kernel/postinst.d/00-chariox-call-audio`: it removes the modules when a kernel image is installed, and the
phone starts with its stock sound. Rebuild the modules for the new kernel (the patches may need porting to its tag).

## Limits

- Proven in one incoming circuit-switched call (2026-12-11): caller recorded with the microphone cut, prompts and
  the caller's replayed voice reached the network. Outgoing calls, VoLTE and long calls are not tried.
- The voice path itself is started by `q6voiced` (qcom-phone-utils) when ModemManager reports the call active.
- One back end per front end in q6routing (upstream limit): during a call the kernel owns MultiMedia4, 5 and 6.
