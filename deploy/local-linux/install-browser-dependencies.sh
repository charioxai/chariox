#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# MP-08/MP-10/MP-11: the native keyboard channel uses /usr/bin/python3; the kernel's
# owned desktop (linux-owned-desktop.mjs) needs these system executables; the pinned
# kernel Chromium (kernel-browser-chromium.lock.json) needs its own shared libraries,
# which a fresh server image lacks (it fails with "libatk-1.0.so.0: cannot open").
set -euo pipefail
# --check changes nothing and needs no root: exit 0 only if everything is there.
check=0; [[ ${1:-} != --check ]] || check=1
root=${CHARIOX_LOCAL_INSTALL_ROOT:-}
python=$root/usr/bin/python3
apt=$root/usr/bin/apt-get
aptcache=$root/usr/bin/apt-cache
# An ordinary user on Debian has no sbin folder in PATH.
ldconfig=ldconfig
for name in "$root/usr/sbin/ldconfig" "$root/sbin/ldconfig"; do [[ ! -x $name ]] || { ldconfig=$name; break; }; done
ldconfig=${CHARIOX_LOCAL_INSTALL_LDCONFIG:-$ldconfig}
require_system_browser=${CHARIOX_LOCAL_INSTALL_REQUIRE_SYSTEM_BROWSER:-0}
desktop=(Xvfb openbox bwrap dbus-daemon setxkbmap)
# Chrome for Testing's runtime libraries (the Playwright/Puppeteer Debian set). Ubuntu 24.04+
# renamed several with a t64 suffix: resolve_package picks whichever the archive has.
chromium_packages=(libasound2 libatk-bridge2.0-0 libatk1.0-0 libatspi2.0-0 libcairo2 libcups2 libdbus-1-3 libdrm2 libgbm1 libglib2.0-0 libnspr4 libnss3 libpango-1.0-0 libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 libxtst6 libxfixes3 libxkbcommon0 libxrandr2)
chromium_sonames=(libasound.so.2 libatk-1.0.so.0 libatk-bridge-2.0.so.0 libatspi.so.0 libcups.so.2 libgbm.so.1 libnspr4.so libnss3.so libxkbcommon.so.0 libXcomposite.so.1 libXdamage.so.1 libXrandr.so.2 libX11.so.6 libXext.so.6 libXtst.so.6)
system_browsers=(/usr/bin/chromium /usr/bin/chromium-browser /usr/bin/google-chrome)
probe() {
  for name in "${desktop[@]}"; do [[ -x $root/usr/bin/$name ]] || return 1; done
  [[ -r $root/etc/at-spi2/accessibility.conf || -r $root/usr/share/defaults/at-spi2/accessibility.conf ]] || return 1
  probe_python
}
# System Python modules that the kernel's helpers import from apt; a test compares the two.
# Row 2315: python-xlib 0.33 is bundled inside the kernel's private browser assets, so older
# system python3-xlib (0.29 on Ubuntu 22.04 and Debian 11, without Xlib.ext.res) no longer blocks it.
probe_python() {
  "$python" -I -B -c 'import pyatspi; from PIL import Image; from gi.repository import GLib, Gio' >/dev/null 2>"${python_said:-/dev/null}"
}
probe_libraries() {
  local cache; cache=$("$ldconfig" -p 2>/dev/null) || return 1
  for name in "${chromium_sonames[@]}"; do grep -qF -- "$name" <<<"$cache" || return 1; done
}
# The browser's private root is made with pivot_root. Ubuntu 26.04 moved it from util-linux
# into util-linux-extra, which a lean image leaves out.
probe_pivot_root() { [[ -x $root/usr/sbin/pivot_root || -x $root/usr/bin/pivot_root ]]; }
probe_system_browser() {
  (( ! require_system_browser )) && return 0
  for candidate in "${system_browsers[@]}"; do [[ -x "$root$candidate" ]] && return 0; done
  return 1
}
resolve_package() {
  if "$aptcache" show "$1t64" >/dev/null 2>&1; then printf '%st64\n' "$1"; else printf '%s\n' "$1"; fi
}
resolve_system_browser_package() {
  if "$aptcache" show chromium >/dev/null 2>&1; then
    printf 'chromium\n'
  elif "$aptcache" show chromium-browser >/dev/null 2>&1; then
    printf 'chromium-browser\n'
  else
    printf 'chromium\n'
  fi
}
if probe && probe_libraries && probe_pivot_root && probe_system_browser; then
  printf '[chariox-install] unchanged system browser dependencies\n'
  exit 0
fi
(( ! check )) || exit 1
if [[ ! -x "$apt" ]]; then
  if (( require_system_browser )) && ! probe_system_browser; then
    printf '[chariox-install] system Chromium missing: install chromium (/usr/bin/chromium, /usr/bin/chromium-browser, or /usr/bin/google-chrome) and browser dependencies, then re-run Setup\n' >&2
  elif probe && probe_libraries; then
    printf '[chariox-install] pivot_root is missing: install the package that has it (util-linux, on newer systems util-linux-extra), then re-run Setup\n' >&2
  else
    printf '[chariox-install] browser dependencies missing: install Python Xlib and Pillow for /usr/bin/python3, %s and the Chromium libraries %s, then re-run Setup\n' "${desktop[*]}" "${chromium_packages[*]}" >&2
  fi
  exit 1
fi
printf '[chariox-install] install system browser dependencies\n'
# A fresh image has empty package lists: only after the update can apt-cache see the t64 names.
DEBIAN_FRONTEND=noninteractive "$apt" update
libraries=()
for name in "${chromium_packages[@]}"; do libraries+=("$(resolve_package "$name")"); done
extra_packages=()
if (( require_system_browser )) && ! probe_system_browser; then
  extra_packages+=("$(resolve_system_browser_package)")
fi
if ! probe_pivot_root && "$aptcache" show util-linux-extra >/dev/null 2>&1; then extra_packages+=(util-linux-extra); fi
DEBIAN_FRONTEND=noninteractive "$apt" install -y --no-install-recommends python3-xlib python3-pil python3-gi python3-pyatspi at-spi2-core xvfb openbox bubblewrap dbus-daemon x11-xkb-utils "${libraries[@]}" "${extra_packages[@]}"
probe && probe_libraries && probe_pivot_root && probe_system_browser || {
  if (( require_system_browser )) && ! probe_system_browser; then
    printf '[chariox-install] system Chromium still missing after installation (expected /usr/bin/chromium, /usr/bin/chromium-browser, or /usr/bin/google-chrome)\n' >&2
  elif probe && probe_libraries; then
    printf '[chariox-install] pivot_root is still missing after installation: install the package that has it, then re-run Setup\n' >&2
  else
    printf '[chariox-install] browser dependencies still missing after installation\n' >&2
    python_said=$(mktemp)
    probe_python || printf "This system's packages are too old for the Browser (%s).\n" "$(tail -n 1 "$python_said")" >&2
    rm -f "$python_said"
  fi
  exit 1
}
