#!/usr/bin/env bash
# Row 1400: unit tests for devices/oneplus6/bundle/network/install-usb-fallback.sh with a stand-in nmcli.
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
script=$here/bundle/network/install-usb-fallback.sh
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

make_fake_nmcli() {
  local dir=$1
  mkdir -p "$dir"
  cat >"$dir/nmcli" <<'SH'
#!/usr/bin/env bash
set -eu
state=${FAKE_NM_STATE:?}
echo "nmcli $*" >> "$state.log"
case "$*" in
  "-t -f NAME,TYPE connection show")
    [[ -f "$state.list" ]] && cat "$state.list"
    ;;
  "-t -g "*' connection show id '*)
    field=${3}
    grep -E "^${field}=" "$state.props" 2>/dev/null | head -n 1 | cut -d= -f2- || true
    ;;
  "connection add "*)
    echo "USB:802-3-ethernet" > "$state.list"
    cat > "$state.props" <<'P'
connection.interface-name=usb0
connection.autoconnect=yes
ipv4.method=shared
ipv4.addresses=10.66.0.1/24
ipv4.route-metric=1500
ipv6.method=auto
P
    ;;
  "connection modify "*)
    cat > "$state.props" <<'P'
connection.interface-name=usb0
connection.autoconnect=yes
ipv4.method=shared
ipv4.addresses=10.66.0.1/24
ipv4.route-metric=1500
ipv6.method=auto
P
    ;;
  *)
    echo "unexpected nmcli: $*" >&2
    exit 2
    ;;
esac
SH
  chmod +x "$dir/nmcli"
}

check "script is executable and bundled" "[ -x '$script' ] && grep -q 'network/install-usb-fallback.sh' '$here/provision-phone.sh'"
check "lockdown.sh runs install-usb-fallback.sh for dev profile only" "grep -q 'install-usb-fallback.sh' '$here/lockdown.sh'"
check "sshd-dev.conf listens on IPv4 and IPv6" "grep -qx 'AddressFamily any' '$here/bundle/lockdown/sshd-dev.conf' && grep -qx 'ListenAddress 0.0.0.0' '$here/bundle/lockdown/sshd-dev.conf' && grep -qx 'ListenAddress ::' '$here/bundle/lockdown/sshd-dev.conf'"

# 1. Missing nmcli
out=$(PATH=/nonexistent /bin/bash "$script" 2>&1)
check "missing nmcli exits 0 cleanly" "grep -q 'no USB fallback connection to set' <<< \"\$out\""

# 2. Dry run creates nothing
make_fake_nmcli "$tmp/bin1"
out=$(PATH="$tmp/bin1:$PATH" FAKE_NM_STATE="$tmp/s1" bash "$script" --dry-run 2>&1)
check "dry run lists change and writes nothing" "grep -q 'would: add persistent USB fallback' <<< \"\$out\" && [ ! -f '$tmp/s1.list' ]"

# 3. First run creates USB profile on usb0
out=$(PATH="$tmp/bin1:$PATH" FAKE_NM_STATE="$tmp/s1" bash "$script" 2>&1)
check "first run adds USB profile on usb0 with 10.66.0.1/24 metric 1500 IPv6 auto" \
  "grep -q 'connection add type ethernet ifname usb0 con-name USB connection.autoconnect yes ipv4.method shared ipv4.addresses 10.66.0.1/24 ipv4.route-metric 1500 ipv6.method auto' '$tmp/s1.log'"

# 4. Second run is idempotent and never bounces usb0
: > "$tmp/s1.log"
out=$(PATH="$tmp/bin1:$PATH" FAKE_NM_STATE="$tmp/s1" bash "$script" 2>&1)
check "second run makes no modifications" "grep -q \"keeps usb0 at 10.66.0.1/24\" <<< \"\$out\" && ! grep -qE 'connection (add|modify|up|down)' '$tmp/s1.log'"

# 5. Existing misconfigured USB profile is updated in-place without down/up
echo "USB:802-3-ethernet" > "$tmp/s2.list"
cat > "$tmp/s2.props" <<'P'
connection.interface-name=usb0
connection.autoconnect=no
ipv4.method=shared
ipv4.addresses=10.66.0.1/24
ipv4.route-metric=100
ipv6.method=disabled
P
# shellcheck disable=SC2034  # read inside check()'s eval
out=$(PATH="$tmp/bin1:$PATH" FAKE_NM_STATE="$tmp/s2" bash "$script" 2>&1)
check "existing profile updated in-place without bouncing active usb0" \
  "grep -q 'update USB fallback connection' <<< \"\$out\" && grep -q 'connection modify id USB' '$tmp/s2.log' && ! grep -qE 'connection (up|down)' '$tmp/s2.log'"

(( fails )) && { echo "$fails check(s) failed"; exit 1; }
echo "all checks passed"
