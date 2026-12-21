# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
FROM node:22.17.1-bookworm@sha256:37ff334612f77d8f999c10af8797727b731629c26f2e83caa6af390998bdc49c AS ca-bundle
RUN echo 'a3413a37a8e09cc21b2c11c9ffb23d92d2fc9d1933c9e7617f5c4fba4f72d37d  /etc/ssl/certs/ca-certificates.crt' | sha256sum --check --strict

# Intentionally omits the kernel and provider toolchains. prepare.mjs verifies
# these immutable browser inputs against the production slice Dockerfile.
FROM node:22-bookworm-slim@sha256:d649c27dae7ba0137b3cef5dd75baa422c08dc3d9e3fc0c23dfb172dc3cc6436
ENV DEBIAN_FRONTEND=noninteractive CHARIOX_SLICE_ROOT=/opt/chariox-slice HOME=/home/slice CHARIOX_SLICE_VIEWER_BACKEND=novnc CHARIOX_SLICE_CHROME_PROFILE=/home/slice/.chariox/browser/chromium
COPY --from=ca-bundle /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
RUN printf '%s\n' 'deb [check-valid-until=no] https://snapshot.debian.org/archive/debian/20260701T000000Z bookworm main' > /etc/apt/sources.list \
  && rm -f /etc/apt/sources.list.d/debian.sources \
  && apt-get -o Acquire::Check-Valid-Until=false update \
  && apt-get install -y --no-install-recommends --allow-downgrades bash chromium chromium-sandbox curl dbus fonts-dejavu fonts-liberation novnc openbox procps python3 python3-xlib tint2 websockify x11-utils x11vnc xdotool xvfb zstd \
  && rm -rf /var/lib/apt/lists/* \
  && groupadd --gid 1001 slice \
  && useradd --uid 1001 --gid 1001 -m -s /bin/bash slice \
  && mkdir -p /opt/chariox-slice/logs /opt/chariox-drill \
  && chown -R slice:slice /opt/chariox-slice
COPY slice-screen.sh browser-cdp.mjs browser-lifecycle.py browser-upload-store.py room-desktop-environment.py slice-keyboard.py native-x11.py x11-text-keyboard.py x11-keymap-fence.py native-fill-targets.py room-native-protection.py native-accessibility.py browser-controller-actions.mjs browser-controller-artifacts.mjs browser-controller-bar.mjs browser-controller-capture.mjs browser-controller-cdp.mjs browser-controller-compatibility.mjs browser-controller-cookie-fence.mjs browser-controller-cursor.mjs browser-controller-dialogs.mjs browser-controller-events.mjs browser-controller-files.mjs browser-controller-frames.mjs kernel-browser-state-signal.mjs browser-controller-history.mjs browser-controller-image.mjs browser-controller-input.mjs browser-controller-notes.mjs browser-controller-permissions.mjs browser-controller-response-bodies.mjs browser-controller-snapshot.mjs browser-controller-upload-staging.mjs browser-controller-web-bot-auth.mjs browser-focus-world.mjs browser-memory.mjs browser-observation-regions.mjs browser-page-permission-shim.mjs browser-page-permissions.mjs browser-password-capture-shim.mjs browser-password-capture.mjs browser-protection-regions.mjs browser-renderer-recovery.mjs kernel-browser-geometry.mjs kernel-browser-native-worker.mjs kernel-browser-pixels.mjs browser-submit-outcome.mjs kernel-browser-node-ref.mjs kernel-browser-payment.mjs kernel-browser-refusal.mjs tint2rc browser-page-fonts.mjs browser-page-font-recorder.mjs /opt/chariox-slice/
# Test-only diagnostic, deliberately absent from the production image.
COPY chromium-sandbox-probe.mjs /opt/chariox-drill/
COPY fixture-server.mjs cdp.mjs profile.mjs /opt/chariox-drill/
RUN chmod 0755 /opt/chariox-slice/*.sh /opt/chariox-slice/*.mjs \
  && chmod -R a+rX /opt/chariox-drill
ARG CHARIOX_DRILL_ID
LABEL io.chariox.chromium-drill="${CHARIOX_DRILL_ID}"
USER slice
WORKDIR /home/slice
CMD ["node", "/opt/chariox-drill/fixture-server.mjs"]
