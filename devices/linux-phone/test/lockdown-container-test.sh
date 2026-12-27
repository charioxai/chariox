#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# lockdown.sh against a scratch Debian trixie root (a container: no systemd running, no phone). Proves that --dry-run
# changes nothing, a first run applies every part, a second run changes nothing, for both profiles; that off takes a
# dev lockdown back to the state before it; the keymap without Ctrl+Alt+Fn; GRUB's command line; autologin.sh
# (greetd initial session, an existing encrypted keyring moved aside once); and shellcheck.
# The image has a GRUB stand-in: /etc/default/grub, and an update-grub that writes /boot/grub/grub.cfg from it.
#   devices/linux-phone/test/lockdown-container-test.sh        (needs docker; about 5 minutes the first time)
# With KIOSK_KERNEL=<linux chariox-kernel> and KIOSK_WEB_UI=<local UI bundle dir> it also signs the real kiosk in to
# that kernel and checks that no command line carries a secret (kiosk-local-ui-argv-in-container.sh).
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
image=chariox-lockdown-test:trixie
docker build -q -t "$image" - <<'DOCKERFILE' >/dev/null
FROM debian:trixie
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \
      systemd phoc squeekboard chromium plymouth plymouth-label dconf-cli openssh-server passwd shellcheck python3 \
      python3-gi gir1.2-gtk-3.0 gir1.2-gtklayershell-0.1 gir1.2-atspi-2.0 at-spi2-core curl ca-certificates \
      openssl libnss3-tools chromium-sandbox fonts-dejavu-core grim python3-pil wtype \
      libxkbcommon-tools xkb-data greetd \
    && rm -rf /var/lib/apt/lists/* && useradd -m mobian && echo mobian:mobian | chpasswd && ssh-keygen -A \
    && printf 'GRUB_DEFAULT=0\nGRUB_CMDLINE_LINUX_DEFAULT="console=ttyAMA0 loglevel=7"\nGRUB_CMDLINE_LINUX=""\n' > /etc/default/grub \
    && printf '#!/bin/sh\nmkdir -p /boot/grub && grep CMDLINE /etc/default/grub > /boot/grub/grub.cfg\n' > /usr/sbin/update-grub \
    && chmod 755 /usr/sbin/update-grub && update-grub
DOCKERFILE
docker run --rm --cap-add SYS_ADMIN --security-opt apparmor=unconfined -v "$here:/src:ro" "$image" bash /src/test/lockdown-in-container.sh
docker run --rm -v "$here:/src:ro" "$image" bash /src/test/lockdown-off-in-container.sh
docker run --rm -v "$here:/src:ro" "$image" bash /src/test/autologin-in-container.sh
docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" "$image" bash /src/test/kiosk-startup-in-container.sh
docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" "$image" bash /src/test/kiosk-kernel-restart-in-container.sh slow
docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" "$image" bash /src/test/kiosk-kernel-restart-in-container.sh late
docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" "$image" bash /src/test/kiosk-kernel-restart-in-container.sh restart
docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" "$image" bash /src/test/kiosk-osk-gate-in-container.sh
docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" "$image" bash /src/test/kiosk-session-bus-in-container.sh
docker run --rm --network none --cap-add SYS_ADMIN --security-opt apparmor=unconfined -v "$here:/src:ro" \
  -v "$here/../../apps/kernel/slice-linux-docker/owned_process_signals.py:/owned/owned_process_signals.py:ro" "$image" bash /src/test/kiosk-use-in-container.sh
docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" "$image" bash /src/test/kiosk-ring-in-container.sh
docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" "$image" bash /src/test/kiosk-own-picture-in-container.sh
if [ -n "${KIOSK_KERNEL:-}" ] && [ -n "${KIOSK_WEB_UI:-}" ]; then
  docker run --rm --network none --cap-add SYS_ADMIN -v "$here:/src:ro" -v "$KIOSK_KERNEL:/kernel/chariox-kernel:ro" \
    -v "$KIOSK_WEB_UI:/web-ui:ro" "$image" bash /src/test/kiosk-local-ui-argv-in-container.sh
fi
