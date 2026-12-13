# Chariox phone image for the OnePlus 6 (Mobian)

Turns a OnePlus 6 running Mobian (Debian trixie arm64, `linux-image-6.12-sdm845`) into a Chariox machine that keeps
its phone shell, and gives the phone's kernel the cellular call audio (`call-audio/`).

| Path | What |
| --- | --- |
| `provision-phone.sh` | Runs as root on the phone from the unpacked image: packages, pinned provider CLIs, the kernel as the product's systemd `--user` unit, the polkit rule, no suspend, NetworkManager's connectivity check (Debian's endpoint, every 20 s: a Wi-Fi without internet gives the default route to mobile data), the call-audio modules, the web app as an app of the phone shell (or `--kiosk`), and `--enroll`. `--dry-run` prints every change. |
| `pack-bundle.sh` | Assembles `chariox-phone-arm64.tar.xz` from the arm64 builds, the display codecs, the call-audio modules and the files of one commit. |
| `bundle/` | Files the image carries: `app/` (app grid entry and `chariox-app.service`), `kiosk/` (`chariox-kiosk.service`, PAM, headless drop-in), `network/` (`nm-connectivity.sh` + `.conf`: provisioning step 3e), `polkit/` (`50-chariox-device.rules`: Wi-Fi, mobile data, SIM PIN and voice calls for the kernel's owner). |
| `call-audio/` | Kernel patches (GPL-2.0), the module build, install/remove and the live call test. See its README. |

## Build an image

1. arm64 builds of `chariox-kernel`, `chariox-cli`, `chariox-app-wasm-worker`, `chariox-app-node-worker` and the
   `chariox` terminal client; the display codecs of `build-ffmpeg.sh` built on the phone.
2. On the phone, as root: `call-audio/build-modules.sh /root/call-audio-modules` (about 10 minutes the first time).
   Copy the directory off the phone.
3. `pack-bundle.sh --rev <commit> --binaries <dir> --codecs <dir> --call-audio <dir> --out <dir>`.

## Provision

```sh
tar -xJf chariox-phone-arm64.tar.xz && cd chariox-phone-arm64
sudo ./provision-phone.sh --app-url https://staging.chariox.com --enroll https://staging.chariox.com
```

The call-audio modules load at the next start of the phone; provisioning never restarts it and says when a
restart is due. On a phone whose kernel build differs from the one the modules were built for, provisioning
installs none of them, says which kernel they need and to rebuild them, and goes on: the phone keeps its stock
sound and its calls work, without an agent on them.

## Limits

- The kernel sets the sound card's mixer only while the kernel's owner (the phone user) holds the seat, that is,
  is signed in: the owner is not in the `audio` group, and the card's ACL goes to the signed-in user. Before the
  first sign-in after a start (greeter, SIM PIN), agent call audio cannot start. Booting straight into the owner's
  session (row 840) settles this.
- The call-audio modules match one kernel build (see `call-audio/README.md`).
- Without the call-audio modules (install refused, or `remove`), the stock codec driver keeps the fault patch 0006
  fixes: after a shutdown that stored a mixer state with HiFi active, the phone starts without its HiFi profile (no
  loudspeaker, so no ringtone; callaudiod finds no card, so a person's call gets no earpiece or microphone).

## Validation cells

Row 1036 cells run on the real phone: fresh provision installs the modules (checksums from the image), boot loads
them, a wrong kernel build is refused cleanly, the kernel owns the call routes and callaudiod's mode in a call it
answers, the agent hears and speaks, the person takes over, `remove` returns to stock, and a normal call answered
in the phone shell is unaffected.

### Mobile time zone

Provisioning installs ModemManager, `mobile-broadband-provider-info`, tzdata and the Python GObject bindings. The system service `chariox-timezone.service` reads the registered operator at boot and follows registration changes over D-Bus, even without the phone shell. It looks up the mobile country code in `serviceproviders.xml` and the country in `zone1970.tab`. It asks timedated to change the system time zone only when the chosen zone differs.

Germany uses Europe/Berlin because the other entry, Büsingen, shares Zurich's current civil time with Berlin. With an unknown or ambiguous country or several zones such as in the US, the service keeps the current setting and logs why. An owner setting for those regions remains future work. Check with `timedatectl` and `journalctl -u chariox-timezone`. Run `test/timezone-container-test.sh` to exercise the service on a private bus.
