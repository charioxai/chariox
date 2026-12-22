#!/bin/bash
set -euo pipefail
# Test the committed image with placeholder builds and a service manager fixture.
# Use the Debian image built by lockdown-container-test.sh.
umask 022
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
git rev-parse HEAD
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{bin,audio,codecs,out}
for b in chariox-kernel chariox-cli chariox-app-wasm-worker chariox-app-node-worker chariox; do echo "$b" > "$tmp/bin/$b"; done
for c in libavcodec.so.61 libavutil.so.59 COPYING.LGPLv2.1 FFMPEG-NOTICE.txt; do echo "$c" > "$tmp/codecs/$c"; done
(cd "$tmp/audio"; echo data > example.ko; echo release=fixture > MANIFEST; sha256sum example.ko MANIFEST > SHA256SUMS)
bash pack-bundle.sh --rev HEAD --binaries "$tmp/bin" --codecs "$tmp/codecs" --call-audio "$tmp/audio" --out "$tmp/out"
docker run --network none --rm -i --memory 1g -v "$tmp/out/chariox-phone-arm64:/bundle:ro" "${IMAGE:-chariox-lockdown-test:trixie}" bash -es <<'IN'
set -eu
cd /bundle
shellcheck -S warning provision-phone.sh
sha256sum --quiet -c SHA256SUMS
grep -F 'lib/chariox/call-audio/SHA256SUMS' SHA256SUMS
id mobian >/dev/null 2>&1 || useradd -m mobian
runuser -u mobian -- mkdir -p /home/mobian/.local/{share/chariox,bin}
echo old > /home/mobian/.local/bin/chariox-kernel
chown mobian:mobian /home/mobian/.local/bin/chariox-kernel
mkdir -p /etc/chariox
echo profile=dev >/etc/chariox/lockdown
mkdir /tmp/fake
chmod 777 /tmp/fake
cat >/usr/local/bin/systemctl <<'SH'
#!/bin/bash
set -eu
cd /tmp/fake
if [[ $1 == --user ]]; then shift; fi
unit=${!#}
case "$1" in
 show) if [[ ($unit == chariox-sim-provision.service || $unit == chariox-link-watch.service || $unit == chariox-touch-boost.service || $unit == chariox-ssc-proximity.service) && ! -f /etc/systemd/system/$unit ]]; then echo not-found; else echo loaded; fi;;
 is-enabled) if [[ -f $unit.enabled ]]; then echo enabled; else echo disabled; exit 1; fi;;
 is-active) if [[ -f $unit.active ]]; then echo active; else echo inactive; exit 3; fi;;
 enable|reenable) touch "$unit.enabled";;
 disable) rm "$unit.enabled";;
 restart) if [[ $unit == chariox-kernel.service && -f fail ]]; then rm fail; exit 9; fi; touch "$unit.active";;
 stop) rm "$unit.active";;
 daemon-reload) true;;
 *) echo "Unexpected command: $1"; exit 1;;
esac
SH
chmod +x /usr/local/bin/systemctl
cat >/usr/local/bin/udevadm <<'SH'
#!/bin/bash
set -eu
case "$*" in
 "control --reload-rules"|"trigger --subsystem-match=input"|"settle --timeout=10")
   printf '%s\n' "$*" >> /tmp/udevadm.log
   ;;
 *) echo "Unexpected udevadm command: $*"; exit 1;;
esac
SH
chmod +x /usr/local/bin/udevadm
: > /tmp/udevadm.log
runuser -u mobian -- touch /tmp/fake/chariox-kernel.service.{enabled,active} /tmp/fake/fail
if ./provision-phone.sh --update --user mobian > /tmp/first 2>&1; then exit 1; fi
grep -F 'exit status 9' /tmp/first || { tail -20 /tmp/first; exit 1; }
! grep -q 'Rollback incomplete' /tmp/first || exit 1
test ! -e /etc/systemd/system/chariox-sim-provision.service
test ! -e /etc/systemd/system/chariox-ssc-proximity.service
test ! -e /etc/dbus-1/system.d/50-chariox-ssc-proximity.conf
test ! -e /etc/udev/rules.d/70-chariox-volume-keys.rules
test "$(wc -l < /tmp/udevadm.log)" = 6
grep -x old /home/mobian/.local/bin/chariox-kernel
test "$(ls -1 /tmp/fake | wc -l)" = 2
for module in lockdown/kiosk_*.py; do
    test ! -e "/usr/local/libexec/chariox/${module##*/}"
done
echo 'Rollback verified after last service failure'
: > /tmp/udevadm.log
./provision-phone.sh --update --user mobian
for module in lockdown/kiosk_*.py; do
    [[ -f $module ]] || continue
    dest=/usr/local/libexec/chariox/${module##*/}
    cmp "$module" "$dest"
    test "$(stat -c %U:%a "$dest")" = root:644
done
cmp udev/70-chariox-volume-keys.rules /etc/udev/rules.d/70-chariox-volume-keys.rules
test "$(stat -c %U:%a /etc/udev/rules.d/70-chariox-volume-keys.rules)" = root:644
test "$(wc -l < /tmp/udevadm.log)" = 3
cmp network/chariox-sim-provision /usr/local/libexec/chariox/chariox-sim-provision
cmp network/chariox-sim-provision.service /etc/systemd/system/chariox-sim-provision.service
cmp sensors/chariox-ssc-proximity /usr/local/libexec/chariox/chariox-ssc-proximity
cmp sensors/chariox-ssc-proximity.service /etc/systemd/system/chariox-ssc-proximity.service
cmp sensors/50-chariox-ssc-proximity.conf /etc/dbus-1/system.d/50-chariox-ssc-proximity.conf
test -e /tmp/fake/chariox-ssc-proximity.service.active
test -e /tmp/fake/chariox-ssc-proximity.service.enabled
test "$(stat -c %U:%a /usr/local/libexec/chariox/chariox-ssc-proximity)" = root:755
test "$(stat -c %U:%a /etc/dbus-1/system.d/50-chariox-ssc-proximity.conf)" = root:644
test -e /tmp/fake/chariox-sim-provision.service.active
test -e /tmp/fake/chariox-sim-provision.service.enabled
test "$(stat -c %U:%a /usr/local/libexec/chariox/chariox-sim-provision)" = root:755
test "$(stat -c %U:%a /home/mobian/.local/bin/chariox-app-wasm-worker)" = mobian:555
: > /tmp/udevadm.log
runuser -u mobian -- touch /tmp/fake/fail
./provision-phone.sh --update --user mobian
test -e /tmp/fake/fail
test ! -s /tmp/udevadm.log
echo 'SIM files, udev rules, service state, ownership and idempotent retry verified'
IN
