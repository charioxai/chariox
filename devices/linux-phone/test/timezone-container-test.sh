#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Run with Debian's real provider and time zone data on a private D-Bus.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
docker build -q -t chariox-timezone-test:trixie - <<'DOCKER'
FROM debian:trixie
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends dbus-daemon python3-dbus python3-gi gir1.2-glib-2.0 mobile-broadband-provider-info tzdata systemd shellcheck
DOCKER
docker run --rm -i -v "$here:/phone:ro" chariox-timezone-test:trixie bash -euo pipefail <<'TEST'
cd /phone
shellcheck --severity=warning provision-phone.sh test/timezone-container-test.sh bundle/network/install-timezone.sh
grep -Fq 'bash "$here/network/install-timezone.sh"' provision-phone.sh
grep -Fq 'mobile-broadband-provider-info' provision-phone.sh
# PID 1 is bash. Have systemctl perform the real enable and stand in for the running service.
systemctl() {
  case "$1" in
    daemon-reload|restart) echo "$*" >> /tmp/actions ;;
    is-active) grep -qx "restart $3" /tmp/actions ;;
    *) command systemctl "$@" ;;
  esac
}
export -f systemctl
step=bundle/network/install-timezone.sh
"$step" --dry-run
test ! -e /etc/systemd/system/chariox-timezone.service
test ! -e /tmp/actions
"$step"
systemd-analyze verify /etc/systemd/system/chariox-timezone.service
systemctl is-enabled chariox-timezone.service
"$step"
diff -u <(printf '%s\n' daemon-reload 'restart chariox-timezone.service') /tmp/actions
dbus-run-session -- python3 test/timezone.py
TEST
