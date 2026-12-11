#!/usr/bin/env bash
# lockdown.sh against a scratch Debian trixie root (a container: no systemd running, no phone). Proves that --dry-run
# changes nothing, a first run applies every part, a second run changes nothing, for both profiles; and shellcheck.
#   devices/oneplus6/test/lockdown-container-test.sh        (needs docker; about 5 minutes the first time)
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
image=chariox-lockdown-test:trixie
docker build -q -t "$image" - <<'DOCKERFILE' >/dev/null
FROM debian:trixie
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \
      systemd phoc squeekboard chromium plymouth plymouth-label dconf-cli openssh-server passwd shellcheck python3 \
    && rm -rf /var/lib/apt/lists/* && useradd -m mobian && echo mobian:mobian | chpasswd && ssh-keygen -A
DOCKERFILE
docker run --rm -v "$here:/src:ro" "$image" bash /src/test/lockdown-in-container.sh
