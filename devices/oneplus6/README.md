# Chariox phone image for the OnePlus 6 (Mobian)

Turns a OnePlus 6 running Mobian (Debian trixie arm64, `linux-image-6.12-sdm845`) into a Chariox machine that keeps
its phone shell, and gives the phone's kernel the cellular call audio (`call-audio/`).

| Path | What |
| --- | --- |
| `provision-phone.sh` | Runs as root on the phone from the unpacked image: packages, pinned provider CLIs, the kernel as the product's systemd `--user` unit, the polkit rule, no suspend, NetworkManager connectivity checks and mobile time zone, the call-audio modules, the web app as an app of the phone shell (or full screen with `--lockdown`), and `--enroll`. `--dry-run` prints every change. |
| `autologin.sh` | `--autologin USER` (phone shell): greetd signs USER in to phosh at boot (its configuration kept once as `.pre-autologin-<date>`), and USER gets a login keyring without a password; an existing login keyring of another kind is moved aside unopened as `login.keyring.pre-autologin-<date>`. An autologin gives PAM no password, so an encrypted login keyring would stay locked and the first secret request would put a password dialog over the shell. Every Chromium the image starts uses `--password-store=basic` and never needs the keyring. |
| `lockdown.sh` | `--lockdown product\|dev`: the phone boots from the Chariox boot screen straight into full-screen Chariox (see Lockdown). Idempotent: a second run changes nothing. |
| `pack-bundle.sh` | Assembles `chariox-phone-arm64.tar.xz` from the arm64 builds, the display codecs, the call-audio modules and the files of one commit. |
| `bundle/` | Files the image carries: `app/` (app grid entry and `chariox-app.service`), `network/` (connectivity and time zone), `camera/` (`camera-access.sh`: the kernel's owner is in the groups `video` and `feedbackd`, which open the cameras and the torch; `--check --pid N` verifies it and whether the running kernel holds them), `power/` (event-driven touchscreen CPU DVFS boost `chariox-touch-boost`), `lockdown/` (the full-screen unit and session, phoc config, Chromium policies, logind and sshd drop-ins, on-screen keyboard default, Plymouth theme `chariox`), `polkit/` (`50-chariox-device.rules`: Wi-Fi, mobile data, SIM PIN and voice calls for the kernel's owner). |
| `test/lockdown-container-test.sh` | `lockdown.sh` against scratch Debian trixie roots in containers: dry run changes nothing, first run applies, second run changes nothing, both profiles; off brings a dev lockdown back to the state before it; the keymap without Ctrl+Alt+Fn switching; GRUB's command line; shellcheck. |
| `test/camera-access-container-test.sh` | `camera/camera-access.sh` in a Debian trixie container: dry run changes nothing, first run adds the user to the groups, second run changes nothing, a missing group is skipped, `--check` fails for a user outside a group and tells a running kernel that started before the group (exit 3) from one that holds it; provisioning calls it and refuses a bundle without it. |
| `call-audio/` | Kernel patches (GPL-2.0), the module build, install/remove and the live call test. See its README. |
| `dev/` | Dev-only diagnostics (not packed into `chariox-phone-arm64.tar.xz`): `chariox-dev-call-recorder.py` and `chariox-dev-call-recorder.service` subscribe to ModemManager1 D-Bus signals (`CallAdded`/`CallDeleted`/`StateChanged`) with zero polling. Tested by `test/dev-call-recorder-test.py`. |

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

## Update an existing phone

Use the complete phone image built above for the target release. Check its archive hash against
the trusted release record before unpacking it in a root-owned directory. The internal checksums
detect damaged files, but do not authenticate the release. With the phone idle, the owner's
graphical session running and exclusive access to the phone, run from that directory:

```sh
sudo ./provision-phone.sh --update --user mobian
```

This updates the application as a unit. Copying individual binaries can leave required services
such as SIM recovery missing. The updater checks the image inventory, stages binaries, workers,
codecs, launchers, helpers and service units for the installed profile, then activates changes.
It enables missing services and checks installed contents, modes, owners and service state.
A detected failure restores previous files and service states. If restoration fails, keep the
reported backup directories for repair. Do not disconnect power during an update.

Enrollment, profile, browser policy and device configuration stay in place. Provisioning is still
required for changes to OS packages, security policy, drivers or boot assets. To check the
transaction without a phone, run `python3 -B test/update-phone-test.py` from this source directory.

## Lockdown

`provision-phone.sh --lockdown product|dev|off` (`lockdown.sh`) turns the phone into a Chariox device. It needs the
Chariox Phone App for calls first: it removes the phone shell (phosh, gnome-calls).

- Full screen: `chariox-kiosk.service` starts phoc (the phone's compositor) on tty1 in a PAM session of the kernel's
  owner, with squeekboard (on-screen keyboard, on by a locked dconf default) and the web app in a maximized Chromium `--app`
  window: phoc shrinks it above the on-screen keyboard (a fullscreen `--kiosk` window stays under it). `--page-scale N`
  zooms the page in that window (1.25 lays the app out 432 CSS pixels wide on the 1080 px panel).
  The local starting screen shows the phone clock above the CX monogram. The logo pulses gently unless GTK
  animations are disabled. After 30 seconds without a connection, “No connection yet”, Wi-Fi and Retry appear.
  Swipe down on the starting screen at any time for the same Wi-Fi panel. This needs the matching local
  terminal client and kernel. Choose a scanned name to use its saved connection or Vault entry. Enter a
  missing password in the masked prompt. If the Vault is locked, unlock it and select the network again.
  After startup, Settings → Wi-Fi on this phone uses the built-in web Wi-Fi panel by default. When AT-SPI mode
  is enabled (`CHARIOX_KIOSK_AT_SPI=1`), `kiosk-session` also passes `local_wifi=1` so Settings → Wi-Fi and the
  swipe-down Wi-Fi tile open the same local panel through `kiosk-start`'s AT-SPI listener, even after USB
  disconnects; the browser can only ask to open the panel, while network selection, password entry and changes
  stay in the local panel, terminal client and kernel. Settings for a different machine still use its own connection.
  Checks continue automatically. A slow sign-in page can finish loading under the logo.
  GTK layer-shell keeps the screen above Chromium while a certificate-verified HTTPS GET checks the configured app
  without cookies or redirects. Chromium handles sign-in in its usual profile. The screen stays up until AT-SPI
  reports a loaded HTTPS document with a visible focusable control. Browser errors retry behind the screen.
  The bundled `cx-monogram.png` is the web app’s `cx-monogram.a10c95a59e390da6.svg` rendered with
  `rsvg-convert -w 80 -h 80` so startup works without an SVG loader.
  The session relaunches Chromium after one second. If five consecutive runs each last less than ten seconds,
  the session stops its own phoc so systemd starts a fresh display. phosh, greetd and the in-shell app are disabled.
- Chromium managed policies (`/etc/chromium/policies/managed/chariox.json`): no `chrome://`, `file://`,
  `devtools://`, `view-source:` pages, no developer tools, incognito, guest, profiles, browser sign-in, extensions or printing.
  New tabs, Home and startup open the installed `--app-url`. Default search and search suggestions are off. Every
  site is blocked except the app's own site (its registrable domain, or the `<ip>.sslip.io` base of a test stack) and
  the sign-in pages listed in `bundle/lockdown/sign-in-hosts` (Cloudflare Access, WorkOS AuthKit and the providers
  AuthKit can offer; a general site such as GitHub only at its sign-in paths); `--allow-origin HOST` adds more.
  On OnePlus 6 the kiosk uses ModemManager and iio-sensor-proxy locally. During dialing, outgoing ringing
  and connected conversations, covering the proximity sensor puts a black touch barrier above the browser
  and keyboard. Uncovering, ending the conversation or losing the sensor restores the display. Without
  a proximity sensor the screen stays usable. No proximity data goes to the web app.
  On sign-in pages, external sites and blocked pages, **Return to Chariox** closes the kiosk browser and
  opens the configured app again with the same profile. An unfinished sign-in may need to start over.
  The control follows the active browser window and sits below the notch. If the first redirect fails before
  a page opens, the startup screen keeps the browser error covered and offers the same return action.
  The managed policy blocks links outside the allowed sites before any request reaches the destination.
  Regional Google redirects use exact HTTPS account hosts from Google's [domain list](https://www.google.com/supported_domains).
  The leading dot after the scheme [excludes subdomains](https://support.google.com/chrome/a/answer/9942583).
  Chromium blocks navigations only (pages and frames): the app's images, requests and relay WebSocket reach any host.
  The kiosk opens the app with `kiosk=1` added to its URL: in that window a link to another site stays in the app
  (its address is copied, with a notice) instead of opening a blocked page. On a panel with a notch, lockdown adds
  `top_inset=<CSS px>`: the cutout height from the device's own gmobile panel data (by device-tree model), divided by
  the window and page scale (32 on the OnePlus 6 at page scale 1.25); the app draws its status bar that tall and
  starts its header below it. Chromium's permission prompts would name the asking site, so the managed policy answers them
  instead: the app's own origin gets notifications, microphone, camera and clipboard without a prompt (the person still
  starts each use, for example the microphone button), and every other permission or origin is refused silently. At every start the kiosk adds `machine=<id>` from the phone's one Chariox installation
  (`~/.chariox/kernels/active/`), so the app knows which machine it runs on; with none or several, no id is added.
- No consoles: getty on tty1-6, the serial getty and console-getty masked; logind `NAutoVTs=0`, `ReserveVT=0`. No
  terminal switch leaves the full screen: phoc builds its keymap with XKB `srvrkeys:none` (locked dconf default), so
  Ctrl+Alt+Fn is no switch key; a switch nothing can refuse (`chvt` as root: the kernel creates the VT, logind always
  lets the session go) is answered by `chariox-vt-guard`, which waits for the kernel's switch event (VT_WAITEVENT)
  and switches straight back to tty1.
- Login: the passwords of root and the owner are locked. product: sshd masked and stopped. dev: sshd with keys only
  on IPv4 and IPv6 including `usb0` (`AddressFamily any`, `ListenAddress 0.0.0.0` and `::`; refused when no authorized
  key exists), plus a persistent NetworkManager `USB` fallback connection (`10.66.0.1/24` shared, IPv6 auto, route
  metric 1500) so the phone stays reachable by cable when Wi-Fi or mobile data is down (row 1400).
- Boot screen: Plymouth theme `chariox` in the initramfs, and `quiet splash loglevel=3` in the kernel command line.
  On the OnePlus 6 the command line is part of the Android boot image: the active slot's image is kept once under
  `/var/lib/chariox/boot-backup/`, its command line edited, and Mobian's `zz-qcom-bootimg` writes the rebuilt
  initramfs into it. On a GRUB machine (the test VM) it goes into `GRUB_CMDLINE_LINUX_DEFAULT`, then `update-grub`.
- The way back: `--lockdown off`, for a dev lockdown only. Before its first change lockdown records what it will
  change (`/var/lib/chariox/lockdown-before`: files as they were, password and unit states); off removes what it
  added, puts back what was there (the boot image from its backup, `/etc/default/grub`, the phone shell, gettys,
  the in-shell app, passwords that were not locked before) and leaves SSH, the installed packages and the boot backup
  as they are. A product phone goes back by fastboot. `provision-phone.sh` without `--lockdown` refuses on a
  locked-down phone.

## Limits

- The kernel sets the sound card's mixer only while the kernel's owner (the phone user) holds the seat: the owner
  is not in the `audio` group, and the card's ACL goes to the user of the active seat session. In the phone shell
  that is after sign-in; with `--lockdown` the full-screen session is the owner's from boot.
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

### Staying online without a cable (row 1309)

Two failures took the phone offline overnight: its Wi-Fi stayed associated but passed no traffic (the chip's firmware stops answering key commands with -110), and no mobile data connection existed to take over.

* Step 3h (`network/install-mobile-data.sh`) creates NetworkManager's gsm connection "Mobile data", the one the kernel's data switch uses, with a route priority (metric 1100) below Wi-Fi (600) and roaming off. `CHARIOX_PHONE_MOBILE_DATA=on` (the default) or `off` sets whether a new connection autoconnects; an existing connection keeps its switch.
* Step 3i installs `chariox-link-watch.service`. Every 4 s it checks the link: when Wi-Fi is associated it probes the Wi-Fi gateway directly (`ping -I <dev>`, confirmed with a direct `curl --interface <dev>` against Debian's connectivity endpoint if ICMP fails, so an associated-but-hung radio is caught in seconds even when `usb0` is connected and ICMP-blocking APs never false-trigger). When an associated Wi-Fi fails twice in a row it starts mobile data (if the switch is on), then reconnects Wi-Fi, then toggles the radio, then reloads `ath10k_snoc`, polling adaptively every second (up to 9, 11 and 12 s) so a working step recovers in under 30 s and a still-hung step escalates early, with one log line per step (`journalctl -u chariox-link-watch`). A ladder that leaves Wi-Fi hung (even while mobile data keeps the phone online) counts as failed and the next waits 2 minutes, doubling with each failure up to 15 minutes; the driver is reloaded at most once in half an hour; and while a call is in progress (read from ModemManager's own `mmcli -J` call list and each call's state) only mobile data is started, never a Wi-Fi step or roam. While healthy on 2.4 GHz, if a strong 5 GHz BSSID of the same SSID is visible, it nudges `wpa_cli -i <dev> roam <bssid>` (with a 5-minute cooldown and without pinning saved profiles, so 2.4 GHz fallback always stays available). It writes `/run/chariox/link-health.json` (`ok`, `degraded`, `recovering` or `offline`, plus current Wi-Fi band/frequency/signal).
* Step 3k (`network/nm-wifi-5ghz.sh`) writes `/etc/NetworkManager/conf.d/51-chariox-wifi-5ghz.conf` (`wifi.powersave=2`) so WCN3990 (`ath10k_snoc`) does not drift into power-save hangs while keeping 2.4 GHz fallback intact.
* Tests: `test/link-watch-test.py` (fake clock, NetworkManager, gateway probe and 5 GHz roaming), `test/mobile-data-test.sh` (stand-in nmcli), `test/nm-wifi-5ghz-container-test.sh` and `test/link-watch-container-test.sh` (the phone's NetworkManager 1.52 in a container: real nmcli output formats, the connection the step creates, and the route switching from Wi-Fi to mobile data). The handset cells (forced-failure `< 30 s` Wi-Fi recovery drill, 12 h unplugged, 1 h on mobile data only, a call rings through) run on the phone.

### A resolver that survives restarts (row 1309)

A DNS server set on a link at run time, as on the USB link from the other end, is forgotten when `systemd-resolved` or NetworkManager restarts, and the restarted kernel then cannot resolve the relay (it caused three install rollbacks). Step 3j (`network/install-resolver-fallback.sh`) writes `/etc/systemd/resolved.conf.d/90-chariox-fallback.conf` with `FallbackDNS` (public resolvers). It is used only when a link has no DNS server of its own, so USB, Wi-Fi and mobile data keep what DHCP or the carrier gives them, and a link with none still resolves across every restart. `test/resolver-fallback-container-test.sh` runs the step in a container with a real `systemd-resolved`: a run-time server is lost on restart and the fallback servers remain.
