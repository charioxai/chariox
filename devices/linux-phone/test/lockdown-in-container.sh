#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Inside the test container (lockdown-container-test.sh). Prints PASS/FAIL per check, exits 1 on any FAIL.
set -uo pipefail
L=(bash /src/lockdown.sh --user mobian --app-url https://app.example.test)
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
# Everything lockdown.sh may touch: path, link target, mode and modification time.
snap() { find /etc /usr/local /usr/share/plymouth/themes /var/lib/chariox /boot -printf '%p|%l|%m|%T@\n' 2>/dev/null | sort; passwd -S root mobian; }

check "shellcheck" "shellcheck -S warning /src/lockdown.sh /src/bundle/lockdown/kiosk-session /src/test/*.sh"
check "chromium policy is JSON" "python3 -m json.tool /src/bundle/lockdown/chromium-policy.json >/dev/null"
check "vt-guard compiles" "python3 -c 'import ast,sys; ast.parse(open(sys.argv[1]).read())' /src/bundle/lockdown/vt-guard"
# phoc builds its keymap from org.gnome.desktop.input-sources: with srvrkeys:none Ctrl+Alt+Fn yields no VT switch.
# The key symbols, not the compat interpret rules (those stay, with no key mapped to them).
xkbcli compile-keymap --layout us | sed -n '/^xkb_symbols/,$p' > /tmp/keymap-stock.txt
xkbcli compile-keymap --layout us --options srvrkeys:none | sed -n '/^xkb_symbols/,$p' > /tmp/keymap-lockdown.txt
check "stock keymap: Ctrl+Alt+F2 switches to VT 2" "grep -q XF86Switch_VT_2 /tmp/keymap-stock.txt"
check "srvrkeys:none keymap: no F key switches VTs" "! grep -q XF86Switch_VT_ /tmp/keymap-lockdown.txt"

# shellcheck disable=SC2034  # read inside the eval'd checks
before=$(snap)
# A dev run without any authorized key is refused before it records or changes anything.
"${L[@]}" --profile dev > /tmp/dev-nokey-fresh.txt 2>&1; rc=$?
check "fresh dev without an SSH key is refused" "[ $rc != 0 ] && grep -q 'no authorized SSH key' /tmp/dev-nokey-fresh.txt"
check "fresh dev without an SSH key changes nothing" "[ \"\$(snap)\" = \"\$before\" ]"
# On a OnePlus 6 without mkbootimg / qbootctl yet, the dry run completes (the boot slot is read only once they exist).
printf 'root=/dev/sda1 mobile.model=enchilada\n' > /tmp/cmdline-enchilada
if unshare -m true 2>/dev/null; then
  unshare -m bash -c 'mount --bind /tmp/cmdline-enchilada /proc/cmdline && "$@"' _ "${L[@]}" --profile product --dry-run > /tmp/dry-op6.txt 2>&1; rc=$?
  check "OnePlus 6 dry run without boot tools exits 0" "[ $rc = 0 ] && grep -q 'active boot slot' /tmp/dry-op6.txt"
  check "OnePlus 6 dry run changes nothing" "[ \"\$(snap)\" = \"\$before\" ]"
else check "OnePlus 6 dry run needs a mount namespace in the test container" "false"; fi
out=$("${L[@]}" --profile product --dry-run 2>&1); rc=$?
echo "$out" > /tmp/dry.txt
check "product dry run exits 0" "[ $rc = 0 ]"
check "product dry run lists changes" "grep -q '^\[lockdown\] would: ' /tmp/dry.txt"
check "product dry run changes nothing" "[ \"\$(snap)\" = \"\$before\" ]"
check "product dry run prints no change" "! grep -q '^\[lockdown\] change: ' /tmp/dry.txt"

"${L[@]}" --profile product > /tmp/run1.txt 2>&1; rc=$?
check "product run 1 exits 0" "[ $rc = 0 ]"
check "product run 1 applies changes" "grep -q '^\[lockdown\] change: ' /tmp/run1.txt"
check "passwords locked" "[ \"\$(passwd -S root | cut -d' ' -f2)\$(passwd -S mobian | cut -d' ' -f2)\" = LL ]"
check "sshd masked" "[ \"\$(systemctl is-enabled ssh.service 2>&1)\" = masked ]"
check "gettys masked" "for u in getty@tty1 getty@tty6 serial-getty@ttyMSM0; do [ \"\$(systemctl is-enabled \$u.service 2>&1)\" = masked ] || exit 1; done"
check "logind keeps no VT" "grep -q '^NAutoVTs=0' /etc/systemd/logind.conf.d/chariox-lockdown.conf && grep -q '^ReserveVT=0' /etc/systemd/logind.conf.d/chariox-lockdown.conf"
check "logind ignores short power press and keeps long-press poweroff" "grep -q '^HandlePowerKey=ignore' /etc/systemd/logind.conf.d/chariox-lockdown.conf && grep -q '^HandlePowerKeyLongPress=poweroff' /etc/systemd/logind.conf.d/chariox-lockdown.conf"
check "kiosk screen controller installed" "[ -f /usr/local/libexec/chariox/kiosk_screen.py ] && [ \"\$(stat -c %a /usr/local/libexec/chariox/kiosk_screen.py)\" = 644 ]"
check "the display program can draw a call in the page's letters" "(cd /usr/local/libexec/chariox && python3 -c 'import json, kiosk_own_picture as own; json.loads(own.LOOK_PATH.read_text())') && [ \"\$(ls /usr/local/libexec/chariox/call-*.png | wc -l)\" = 4 ] && fc-list | grep -q '/chariox/instrument-sans-latin\.'"
check "kiosk unit enabled, runs phoc as mobian" "[ -L /etc/systemd/system/graphical.target.wants/chariox-kiosk.service ] && grep -q '^User=mobian' /etc/systemd/system/chariox-kiosk.service && grep -q '^ExecStart=/usr/bin/env DBUS_SESSION_BUS_ADDRESS=disabled: /usr/bin/phoc ' /etc/systemd/system/chariox-kiosk.service"
check "kiosk unit verifies (systemd-analyze)" "systemd-analyze verify /etc/systemd/system/chariox-kiosk.service > /tmp/verify.txt 2>&1"
check "boots to graphical.target" "[ \"\$(systemctl get-default)\" = graphical.target ]"
check "Chromium policy managed" "python3 -m json.tool /etc/chromium/policies/managed/chariox.json >/dev/null"
# The app can use other origins for sign-in and the relay.
app_policy() {
  python3 - "$1" <<'PYTHON'
import json, sys
p = json.load(open("/etc/chromium/policies/managed/chariox.json"))
assert p["NewTabPageLocation"] == p["HomepageLocation"] == sys.argv[1]
assert p["HomepageIsNewTabPage"] is False
assert p["RestoreOnStartup"] == 4 and p["RestoreOnStartupURLs"] == [sys.argv[1]]
PYTHON
}
# Row 1070: the kiosk is a maximized app window, so a new window (Ctrl+N, Ctrl+T) has an address bar. Only the app's
# site and the sign-in hosts load there; everything else is blocked.
site_policy() {
  python3 - "$@" <<'PYTHON'
import json, re, sys
p = json.load(open("/etc/chromium/policies/managed/chariox.json"))
assert "*" in p["URLBlocklist"], p["URLBlocklist"]
sign_in = [line.split("#")[0].strip() for line in open("/src/bundle/lockdown/sign-in-hosts") if line.split("#")[0].strip()]
for host in ("cloudflareaccess.com", "workos.com", "authkit.app", "https://.accounts.google.com", "github.com/login"):
    assert host in sign_in, host
for host in ("accounts.google.fi", "accounts.google.co.uk", "accounts.google.com.br"):
    assert "https://." + host in sign_in, host
regional = [entry for entry in sign_in if "google." in entry]
assert len(set(regional)) == len(regional)
for entry in regional:
    assert re.fullmatch(r"https://\.accounts\.google\.(?:com?\.)?[a-z]{2,3}", entry), entry
assert "github.com" not in sign_in, "a general site opens at its sign-in pages only"
assert p["URLAllowlist"] == [sys.argv[1], "http://127.0.0.1", "ws://127.0.0.1", *sign_in, *sys.argv[2:]], p["URLAllowlist"]
PYTHON
}
check "new tab, home and startup open the installed app" "app_policy 'https://app.example.test?kiosk=1'"
check "the kiosk tells the app it is a kiosk window" "grep -qx 'CHARIOX_KIOSK_URL=https://app.example.test?kiosk=1' /etc/chariox/kiosk.env"
check "every site but the app's and sign-in is blocked" "site_policy example.test"
# Permission prompts name the asking site: the app's own origin is allowed without asking, everything else refused silently.
check "no permission prompt: the app's origin allowed, the rest refused" "python3 - <<'PYTHON'
import json
p = json.load(open('/etc/chromium/policies/managed/chariox.json'))
for key in ('NotificationsAllowedForUrls', 'AudioCaptureAllowedUrls', 'VideoCaptureAllowedUrls', 'ClipboardAllowedForUrls', 'AutomaticFullscreenAllowedForUrls'):
    assert p[key] == ['https://app.example.test', 'http://127.0.0.1:*'], (key, p.get(key))
assert p['AudioCaptureAllowed'] is False and p['VideoCaptureAllowed'] is False
for key in ('DefaultNotificationsSetting', 'DefaultClipboardSetting', 'DefaultGeolocationSetting', 'DefaultSensorsSetting',
            'DefaultWebBluetoothGuardSetting', 'DefaultWebUsbGuardSetting', 'DefaultSerialGuardSetting',
            'DefaultWebHidGuardSetting', 'DefaultWindowManagementSetting', 'DefaultLocalFontsSetting'):
    assert p[key] == 2, (key, p.get(key))
PYTHON"
# A fullscreen (--kiosk) window stays under the on-screen keyboard; a maximized app window shrinks above it.
check "kiosk runs Chromium as a maximized app window, not fullscreen" "grep -q -- '--app=\"\$(app_url)\" --start-maximized' /usr/local/libexec/chariox/kiosk-session && ! grep -v -- '--local-ui-ticket' /usr/local/libexec/chariox/kiosk-session | grep -q -- '--kiosk'"
check "kiosk gates squeekboard via kiosk-osk-gate while keeping Wayland IME for external sign-in hosts" "test -x /usr/local/libexec/chariox/kiosk-osk-gate && grep -q '/usr/local/libexec/chariox/kiosk-osk-gate' /usr/local/libexec/chariox/kiosk-session && grep -q -- '--enable-wayland-ime --wayland-text-input-version=3' /usr/local/libexec/chariox/kiosk-session"
check "kiosk-osk-gate decision helper suppresses squeekboard only when active toplevel carries U+2060 sentinel" "python3 - <<'PY'
import importlib.machinery, importlib.util
loader = importlib.machinery.SourceFileLoader('kiosk_osk_gate', '/usr/local/libexec/chariox/kiosk-osk-gate')
spec = importlib.util.spec_from_loader(loader.name, loader)
mod = importlib.util.module_from_spec(spec)
loader.exec_module(mod)
assert mod.should_run_squeekboard({}) is True
assert mod.should_run_squeekboard({1: {'title': 'Sign in', 'activated': True}}) is True
assert mod.should_run_squeekboard({1: {'title': 'Sign in to Chariox - WorkOS', 'activated': True}}) is True
assert mod.should_run_squeekboard({1: {'title': 'Chariox\u2060', 'activated': True}}) is False
assert mod.should_run_squeekboard({1: {'title': 'Chariox\u2060', 'activated': False}, 2: {'title': 'Wi-Fi', 'activated': True}}) is True
PY"
check "no page scale unless asked" "! grep -q CHARIOX_KIOSK_PAGE_SCALE /etc/chariox/kiosk.env"
check "default search and suggestions disabled" "python3 -c 'import json; p=json.load(open(\"/etc/chromium/policies/managed/chariox.json\")); assert p[\"DefaultSearchProviderEnabled\"] is False and p[\"SearchSuggestEnabled\"] is False'"
check "five fast Chromium exits restart only the ancestor phoc" "unshare -m bash /src/test/kiosk-crash-in-container.sh 0"
check "a stable Chromium run resets the fast-exit count" "unshare -m bash /src/test/kiosk-crash-in-container.sh 3"
# The kiosk is the product: no browser "Save password?" or autofill bubble over it.
check "Chromium never offers to save passwords" "python3 -c 'import json,sys; p=json.load(open(sys.argv[1])); sys.exit(not (p[\"PasswordManagerEnabled\"] is False and p[\"AutofillAddressEnabled\"] is False and p[\"AutofillCreditCardEnabled\"] is False))' /etc/chromium/policies/managed/chariox.json"
check "on-screen keyboard on by default (dconf)" "[ -f /etc/dconf/db/local ] && grep -qx 'system-db:local' /etc/dconf/profile/user"
check "Plymouth theme chariox" "[ \"\$(plymouth-set-default-theme)\" = chariox ]"
check "VT guard enabled" "[ -L /etc/systemd/system/graphical.target.wants/chariox-vt-guard.service ] && systemd-analyze verify /etc/systemd/system/chariox-vt-guard.service >> /tmp/verify.txt 2>&1"
check "keymap option locked in dconf" "grep -q \"xkb-options=\\['srvrkeys:none'\\]\" /etc/dconf/db/local.d/50-chariox-keyboard && grep -q input-sources/xkb-options /etc/dconf/db/local.d/locks/50-chariox-keyboard"
check "GRUB command line quiet" "grep -q '^GRUB_CMDLINE_LINUX_DEFAULT=\"console=ttyAMA0 quiet splash loglevel=3\"' /etc/default/grub && grep -q 'quiet splash loglevel=3' /boot/grub/grub.cfg"
check "phoc scale 2 by default (fits Chromium on the 1080 px panel)" "grep -q '^\[output:DSI-1\]' /etc/chariox/phoc.ini && grep -qx 'scale = 2' /etc/chariox/phoc.ini"

# shellcheck disable=SC2034  # read inside the eval'd checks
after1=$(snap)
"${L[@]}" --profile product > /tmp/run2.txt 2>&1; rc=$?
check "product run 2 exits 0" "[ $rc = 0 ]"
check "product run 2 changes nothing (output)" "! grep -qE '^\[lockdown\] (change|would): ' /tmp/run2.txt"
check "product run 2 changes nothing (files)" "[ \"\$(snap)\" = \"\$after1\" ]"

"${L[@]}" --profile dev > /tmp/dev-nokey.txt 2>&1; rc=$?
check "dev without an SSH key is refused" "[ $rc != 0 ] && grep -q 'no authorized SSH key' /tmp/dev-nokey.txt"
install -d -m 0700 /root/.ssh && echo "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKeyOnlyForTheContainerTest0000000000 test" > /root/.ssh/authorized_keys
L=(bash /src/lockdown.sh --user mobian --app-url 'https://other.example.test/terminal?ui=os&view=phone#start')
"${L[@]}" --profile dev > /tmp/dev1.txt 2>&1; rc=$?
check "dev run 1 exits 0" "[ $rc = 0 ]"
check "changed app URL reaches the managed policy intact" "app_policy 'https://other.example.test/terminal?ui=os&view=phone&kiosk=1#start'"
# shellcheck disable=SC2034  # read inside the eval'd check
sshd_out=$(sshd -T 2>/dev/null || true)
check "dev: sshd enabled, keys only, IPv4+IPv6 listeners" "systemctl is-enabled --quiet ssh.service && [ \"\$(grep -E '^(passwordauthentication|kbdinteractiveauthentication|addressfamily) ' <<<\"\$sshd_out\" | sort | tr '\n' ' ')\" = 'addressfamily any kbdinteractiveauthentication no passwordauthentication no ' ] && grep -Fxq 'listenaddress 0.0.0.0:22' <<<\"\$sshd_out\" && grep -Fxq 'listenaddress [::]:22' <<<\"\$sshd_out\""
# shellcheck disable=SC2034  # read inside the eval'd checks
after2=$(snap)
"${L[@]}" --profile dev > /tmp/dev2.txt 2>&1; rc=$?
check "dev run 2 changes nothing" "[ $rc = 0 ] && ! grep -qE '^\[lockdown\] (change|would): ' /tmp/dev2.txt && [ \"\$(snap)\" = \"\$after2\" ]"
check "changed app URL keeps its site rule" "site_policy example.test"
# A test stack: its site is the <ip>.sslip.io base (app and relay hosts), a page scale and an extra sign-in host.
"${L[0]}" "${L[1]}" --user mobian --app-url 'https://pr0-x.val.51-255-87-178.sslip.io/terminal?ui=os' --page-scale 1.25 --allow-origin accounts.google.com --profile dev > /tmp/dev-stack.txt 2>&1; rc=$?
check "stack run exits 0" "[ $rc = 0 ]"
check "stack: site is the sslip.io base, extra sign-in host kept" "site_policy 51-255-87-178.sslip.io accounts.google.com"
check "stack: page scale reaches the kiosk" "grep -qx 'CHARIOX_KIOSK_PAGE_SCALE=1.25' /etc/chariox/kiosk.env && grep -qx 'CHARIOX_KIOSK_URL=https://pr0-x.val.51-255-87-178.sslip.io/terminal?ui=os&kiosk=1' /etc/chariox/kiosk.env"
"${L[0]}" "${L[1]}" --user mobian --app-url https://app.example.test --page-scale 1x --profile dev > /tmp/dev-badscale.txt 2>&1; rc=$?
check "a page scale that is not a number is refused" "[ $rc = 2 ] && grep -q 'page-scale must be a number' /tmp/dev-badscale.txt"

# The notch: top_inset comes from the device's own gmobile panel data (here the OnePlus 6 cutout, 80 px tall), divided by
# the window and page scale. A machine without that data (every run above) gets no top_inset.
check "no notch data, no top_inset" "! grep -q top_inset /etc/chariox/kiosk.env"
mkdir -p /tmp/notch/bin
cat > /tmp/notch/bin/gresource <<'FAKE'
#!/bin/sh
[ "$1" = extract ] && [ "$3" = /org/gnome/gmobile/devices/display-panels/oneplus,enchilada.json ] || exit 1
printf '%s' '{"name":"Oneplus 6","x-res":1080,"y-res":2280,"border-radius":80,"cutouts":[{"name":"notch","path":"M 357 0  A 24 24 0 0 1 381 22  A 64 64 0 0 0 445 80  L 635 80  A 64 64 0 0 0 699 22  A 24 24 0 0 1 723 0  Z"}]}'
FAKE
chmod 755 /tmp/notch/bin/gresource
printf 'oneplus,enchilada\0qcom,sdm845\0' > /tmp/notch/compatible
notch_run() {
  unshare -m bash -c 'mount -t tmpfs none /sys/firmware && mkdir -p /sys/firmware/devicetree/base && cp /tmp/notch/compatible /sys/firmware/devicetree/base/ &&
    mkdir -p /usr/lib/notch-test && touch /usr/lib/notch-test/libgmobile.so.0 && PATH=/tmp/notch/bin:$PATH "$@"; rc=$?; rm -rf /usr/lib/notch-test; exit $rc' _ "$@"
}
notch_run "${L[0]}" "${L[1]}" --user mobian --app-url 'https://pr0-x.val.51-255-87-178.sslip.io/terminal?ui=os' --page-scale 1.25 --profile dev > /tmp/notch1.txt 2>&1; rc=$?
check "OnePlus 6 notch at page scale 1.25: top_inset=32" "[ $rc = 0 ] && grep -qx 'CHARIOX_KIOSK_URL=https://pr0-x.val.51-255-87-178.sslip.io/terminal?ui=os&kiosk=1&top_inset=32' /etc/chariox/kiosk.env"
check "new tab and home keep top_inset" "app_policy 'https://pr0-x.val.51-255-87-178.sslip.io/terminal?ui=os&kiosk=1&top_inset=32'"
notch_run "${L[0]}" "${L[1]}" --user mobian --app-url 'https://app.example.test#start' --profile dev > /tmp/notch2.txt 2>&1; rc=$?
check "OnePlus 6 notch without page scale: top_inset=40, before the fragment" "[ $rc = 0 ] && grep -qx 'CHARIOX_KIOSK_URL=https://app.example.test?kiosk=1&top_inset=40#start' /etc/chariox/kiosk.env"
# machine=: the kiosk asks the phone's own Chariox installation at every start.
sed -n '/^app_url() {/,/^}/p' /src/bundle/lockdown/kiosk-session > /tmp/app-url.sh
mkdir -p /tmp/kh/.chariox/kernels/active
app_url_for() {
  if [ "$#" -ge 2 ]; then
    HOME=/tmp/kh CHARIOX_KIOSK_URL="$1" CHARIOX_KIOSK_AT_SPI="$2" sh -c '. /tmp/app-url.sh; app_url'
  else
    HOME=/tmp/kh CHARIOX_KIOSK_URL="$1" sh -c 'unset CHARIOX_KIOSK_AT_SPI; . /tmp/app-url.sh; app_url'
  fi
}
check "no installation yet: the URL as configured" "[ \"\$(app_url_for 'https://a.test/?kiosk=1#x')\" = 'https://a.test/?kiosk=1#x' ]"
touch /tmp/kh/.chariox/kernels/active/kernel-0123abcd.json
check "the phone's machine id joins the URL before the fragment (default AT-SPI off omits local_wifi)" "[ \"\$(app_url_for 'https://a.test/?kiosk=1&top_inset=32#x')\" = 'https://a.test/?kiosk=1&top_inset=32&machine=kernel-0123abcd#x' ]"
check "machine id without a fragment (default AT-SPI off omits local_wifi)" "[ \"\$(app_url_for 'https://a.test/?kiosk=1')\" = 'https://a.test/?kiosk=1&machine=kernel-0123abcd' ]"
check "explicit CHARIOX_KIOSK_AT_SPI=0 omits local_wifi" "[ \"\$(app_url_for 'https://a.test/?kiosk=1' 0)\" = 'https://a.test/?kiosk=1&machine=kernel-0123abcd' ]"
check "CHARIOX_KIOSK_AT_SPI=1 adds local_wifi=1 before the fragment" "[ \"\$(app_url_for 'https://a.test/?kiosk=1&top_inset=32#x' 1)\" = 'https://a.test/?kiosk=1&top_inset=32&machine=kernel-0123abcd&local_wifi=1#x' ]"
check "CHARIOX_KIOSK_AT_SPI=1 adds local_wifi=1 without a fragment" "[ \"\$(app_url_for 'https://a.test/?kiosk=1' 1)\" = 'https://a.test/?kiosk=1&machine=kernel-0123abcd&local_wifi=1' ]"
touch /tmp/kh/.chariox/kernels/active/kernel-4567ef01.json
check "two installations: no machine id guessed" "[ \"\$(app_url_for 'https://a.test/?kiosk=1')\" = 'https://a.test/?kiosk=1' ]"
check "two installations with CHARIOX_KIOSK_AT_SPI=1: no machine id or local_wifi guessed" "[ \"\$(app_url_for 'https://a.test/?kiosk=1' 1)\" = 'https://a.test/?kiosk=1' ]"
check "kiosk_bootstrap.py installed" "[ -f /usr/local/libexec/chariox/kiosk_bootstrap.py ]"
check "kiosk_toplevel.py installed" "[ -f /usr/local/libexec/chariox/kiosk_toplevel.py ]"
check "kiosk loopback bootstrap offline tests pass" "python3 /src/test/kiosk-fast-startup.py --offline >/dev/null 2>&1"
check "kiosk_toplevel unit tests pass" "python3 -m unittest /src/test/kiosk-toplevel-test.py >/dev/null 2>&1"
check "wide-spacebar squeekboard layouts installed" "[ -f /usr/local/share/chariox/squeekboard/keyboards/us.yaml ] && [ -f /usr/local/share/chariox/squeekboard/keyboards/email/us.yaml ] && grep -q 'spaceline:' /usr/local/share/chariox/squeekboard/keyboards/us.yaml"
check "kiosk-session omits --force-renderer-accessibility by default and enables it only with CHARIOX_KIOSK_AT_SPI=1" "grep -q 'CHARIOX_KIOSK_AT_SPI' /usr/local/libexec/chariox/kiosk-session && ! grep -q '^[^#]*--force-renderer-accessibility --ozone-platform=wayland' /usr/local/libexec/chariox/kiosk-session"

if (( fails )); then
  for f in /tmp/verify.txt /tmp/dry.txt /tmp/run1.txt /tmp/run2.txt /tmp/dev-nokey.txt /tmp/dev1.txt /tmp/dev2.txt; do echo "==== $f"; cat "$f"; done
  echo "$fails check(s) failed"; exit 1
fi
echo "==== product dry run (what --lockdown product changes on a fresh phone)"; cat /tmp/dry.txt
echo "all checks passed"
