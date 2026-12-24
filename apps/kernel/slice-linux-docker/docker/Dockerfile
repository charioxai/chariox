# syntax=docker/dockerfile:1@sha256:ecfaec9ed6d810b56388c508f4121597bfbba70d41a6dfeee4d8cad5f295fc32
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
FROM node:22.17.1-bookworm@sha256:37ff334612f77d8f999c10af8797727b731629c26f2e83caa6af390998bdc49c AS ca-bundle
RUN echo 'a3413a37a8e09cc21b2c11c9ffb23d92d2fc9d1933c9e7617f5c4fba4f72d37d  /etc/ssl/certs/ca-certificates.crt' | sha256sum --check --strict

FROM rust:1.99.1-bookworm@sha256:9181b56c2a21ab1d5e73cffe04fc762426d30aa7fac3c91141dd033f49a7fc8b AS ffmpeg-builder
WORKDIR /opt/chariox-ffmpeg
COPY --from=ca-bundle /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
RUN printf '%s\n' 'deb [check-valid-until=no] https://snapshot.debian.org/archive/debian/20260701T000000Z bookworm main' > /etc/apt/sources.list \
  && rm -f /etc/apt/sources.list.d/debian.sources \
  && apt-get -o Acquire::Check-Valid-Until=false update \
  && apt-get install -y --no-install-recommends \
    binutils \
    curl \
    nasm \
    pkg-config \
    python3 \
    xz-utils \
  && rm -rf /var/lib/apt/lists/*
COPY apps/kernel/slice-linux-docker/display-codecs /opt/chariox-ffmpeg/display-codecs
COPY apps/kernel/slice-linux-docker/docker/check-prebuilt-glibc.sh /opt/chariox-ffmpeg/docker/check-prebuilt-glibc.sh
RUN CHARIOX_GLIBC_FLOOR=2.36 bash /opt/chariox-ffmpeg/display-codecs/build-ffmpeg.sh --output /opt/chariox-display-codecs

FROM rust:1.99.1-bookworm@sha256:9181b56c2a21ab1d5e73cffe04fc762426d30aa7fac3c91141dd033f49a7fc8b AS rust-builder
WORKDIR /opt/chariox-source
COPY --from=ca-bundle /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=ffmpeg-builder /opt/chariox-display-codecs /opt/chariox-display-codecs
RUN printf '%s\n' 'deb [check-valid-until=no] https://snapshot.debian.org/archive/debian/20260701T000000Z bookworm main' > /etc/apt/sources.list \
  && rm -f /etc/apt/sources.list.d/debian.sources \
  && apt-get -o Acquire::Check-Valid-Until=false update \
  && apt-get install -y --no-install-recommends \
    cmake \
    libclang-dev \
    libdbus-1-dev \
    libssl-dev \
    libwebp-dev \
    libx11-dev \
    libxcomposite-dev \
    libxdamage-dev \
    libxext-dev \
    libxtst-dev \
    libx264-dev \
    libyuv-dev \
    pkg-config \
    protobuf-compiler \
  && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY docs/runtime-card-types.json docs/runtime-card-types.json
COPY docs/card-decisions.json docs/card-decisions.json
COPY fixtures fixtures
COPY patches/ureq patches/ureq
COPY adapters/rust adapters/rust
COPY apps/aegs-dummy apps/aegs-dummy
COPY apps/kernel apps/kernel
COPY packages/kernel-client/src/default-control-plane.ts packages/kernel-client/src/default-control-plane.ts
COPY apps/relay apps/relay
COPY deploy/runtime-release deploy/runtime-release
COPY deploy/local-linux deploy/local-linux
COPY examples/workflow-code examples/workflow-code
COPY packages/aegs-sdk packages/aegs-sdk
COPY packages/device-interface packages/device-interface
COPY packages/event-protocol packages/event-protocol
COPY packages/kernel-release-tests packages/kernel-release-tests
COPY packages/app-package packages/app-package
COPY packages/app-runtime packages/app-runtime
COPY packages/app-wit packages/app-wit
COPY packages/app-wasm-worker packages/app-wasm-worker
COPY packages/app-node-worker packages/app-node-worker
COPY packages/app-sdk-rust packages/app-sdk-rust
COPY packages/app-sdk-tools packages/app-sdk-tools
COPY apps/kernel/slice-linux-docker/prebuilt /opt/chariox-prebuilt
RUN cargo metadata --locked --no-deps --format-version 1 > /dev/null
ARG CHARIOX_PREBUILT_RUNTIME=0
ARG CARGO_PROFILE_RELEASE_OPT_LEVEL=3
ARG CHARIOX_RUNTIME_BUILD_PROFILE=release
ARG CHARIOX_CARGO_BUILD_JOBS=1
ARG CHARIOX_SOURCE_COMMIT=""
RUN mkdir -p /opt/chariox-runtime-bin /opt/chariox-runtime-lib/chariox/display-codecs \
  && case "$CHARIOX_CARGO_BUILD_JOBS" in 1|2) ;; *) echo "Cargo jobs must be 1 or 2" >&2; exit 2 ;; esac \
  && if [ -n "$CHARIOX_SOURCE_COMMIT" ]; then \
      case "$CHARIOX_SOURCE_COMMIT" in \
        *[!0-9a-f]*) echo "CHARIOX_SOURCE_COMMIT must be a 40-character lowercase hex commit" >&2; exit 2 ;; \
      esac; \
      [ "${#CHARIOX_SOURCE_COMMIT}" -eq 40 ] || { echo "CHARIOX_SOURCE_COMMIT must be a 40-character lowercase hex commit" >&2; exit 2; }; \
      export CHARIOX_SOURCE_COMMIT; \
    else \
      unset CHARIOX_SOURCE_COMMIT; \
    fi \
  && if [ "$CHARIOX_PREBUILT_RUNTIME" = "1" ]; then \
      test -x /opt/chariox-prebuilt/chariox-kernel \
      && test -x /opt/chariox-prebuilt/chariox-relay \
      && bash apps/kernel/slice-linux-docker/docker/check-prebuilt-glibc.sh /opt/chariox-prebuilt/chariox-kernel /opt/chariox-prebuilt/chariox-relay \
      && if [ -n "${CHARIOX_SOURCE_COMMIT:-}" ]; then \
        actual_commit="$(/opt/chariox-prebuilt/chariox-kernel --source-commit)" \
        && [ "$actual_commit" = "$CHARIOX_SOURCE_COMMIT" ] \
        || { echo "prebuilt chariox-kernel --source-commit ($actual_commit) did not match CHARIOX_SOURCE_COMMIT ($CHARIOX_SOURCE_COMMIT)" >&2; exit 2; }; \
      fi \
      && install -m 0755 /opt/chariox-prebuilt/chariox-kernel /opt/chariox-runtime-bin/chariox-kernel \
      && install -m 0755 /opt/chariox-prebuilt/chariox-relay /opt/chariox-runtime-bin/chariox-relay \
      && if [ -e /opt/chariox-prebuilt/chariox ]; then \
        install -m 0755 /opt/chariox-prebuilt/chariox /opt/chariox-runtime-bin/chariox; \
      fi \
      && if [ -f /opt/chariox-prebuilt/libavcodec.so.61 ] && [ -f /opt/chariox-prebuilt/libavutil.so.59 ]; then \
        bash apps/kernel/slice-linux-docker/docker/check-prebuilt-glibc.sh /opt/chariox-prebuilt/libavcodec.so.61 /opt/chariox-prebuilt/libavutil.so.59 /opt/chariox-prebuilt/libva.so.2 /opt/chariox-prebuilt/libva-drm.so.2 /opt/chariox-prebuilt/libdrm.so.2 \
        && test -f /opt/chariox-prebuilt/COPYING.LGPLv2.1 \
        && test -f /opt/chariox-prebuilt/COPYING.VAAPI-MIT \
        && test -f /opt/chariox-prebuilt/FFMPEG-NOTICE.txt \
        && install -m 0644 /opt/chariox-prebuilt/libavcodec.so.61 /opt/chariox-runtime-lib/chariox/display-codecs/libavcodec.so.61 \
        && install -m 0644 /opt/chariox-prebuilt/libavutil.so.59 /opt/chariox-runtime-lib/chariox/display-codecs/libavutil.so.59 \
        && install -m 0644 /opt/chariox-prebuilt/libva.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libva.so.2 \
        && install -m 0644 /opt/chariox-prebuilt/libva-drm.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libva-drm.so.2 \
        && install -m 0644 /opt/chariox-prebuilt/libdrm.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libdrm.so.2 \
        && install -m 0644 /opt/chariox-prebuilt/COPYING.LGPLv2.1 /opt/chariox-runtime-lib/chariox/display-codecs/COPYING.LGPLv2.1 \
        && install -m 0644 /opt/chariox-prebuilt/COPYING.VAAPI-MIT /opt/chariox-runtime-lib/chariox/display-codecs/COPYING.VAAPI-MIT \
        && install -m 0644 /opt/chariox-prebuilt/FFMPEG-NOTICE.txt /opt/chariox-runtime-lib/chariox/display-codecs/FFMPEG-NOTICE.txt; \
      else \
        install -m 0644 /opt/chariox-display-codecs/lib/libavcodec.so.61 /opt/chariox-runtime-lib/chariox/display-codecs/libavcodec.so.61 \
        && install -m 0644 /opt/chariox-display-codecs/lib/libavutil.so.59 /opt/chariox-runtime-lib/chariox/display-codecs/libavutil.so.59 \
        && install -m 0644 /opt/chariox-display-codecs/lib/libva.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libva.so.2 \
        && install -m 0644 /opt/chariox-display-codecs/lib/libva-drm.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libva-drm.so.2 \
        && install -m 0644 /opt/chariox-display-codecs/lib/libdrm.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libdrm.so.2 \
        && install -m 0644 /opt/chariox-display-codecs/lib/COPYING.LGPLv2.1 /opt/chariox-runtime-lib/chariox/display-codecs/COPYING.LGPLv2.1 \
        && install -m 0644 /opt/chariox-display-codecs/lib/COPYING.VAAPI-MIT /opt/chariox-runtime-lib/chariox/display-codecs/COPYING.VAAPI-MIT \
        && install -m 0644 /opt/chariox-display-codecs/lib/FFMPEG-NOTICE.txt /opt/chariox-runtime-lib/chariox/display-codecs/FFMPEG-NOTICE.txt; \
      fi; \
    else \
      case "$CHARIOX_RUNTIME_BUILD_PROFILE" in \
        release) \
          CHARIOX_NATIVE_DISPLAY_INCLUDE=/opt/chariox-display-codecs/include CARGO_BUILD_JOBS="$CHARIOX_CARGO_BUILD_JOBS" CARGO_INCREMENTAL=0 cargo build --locked --features native-display --release --package chariox-kernel --bin chariox-kernel --bin chariox-managed-bootstrap \
          && CARGO_BUILD_JOBS="$CHARIOX_CARGO_BUILD_JOBS" CARGO_INCREMENTAL=0 cargo build --locked --release --package chariox-relay --bin chariox-relay \
          && CARGO_BUILD_JOBS="$CHARIOX_CARGO_BUILD_JOBS" CARGO_INCREMENTAL=0 cargo build --locked --release --package chariox-app-package --bin chariox-app-package \
          && CARGO_BUILD_JOBS="$CHARIOX_CARGO_BUILD_JOBS" CARGO_INCREMENTAL=0 cargo build --locked --release --package chariox-app-wasm-worker --bin chariox-app-wasm-worker \
          && CARGO_BUILD_JOBS="$CHARIOX_CARGO_BUILD_JOBS" CARGO_INCREMENTAL=0 cargo build --locked --release --package chariox-app-node-worker --bin chariox-app-node-worker \
          && CHARIOX_GLIBC_FLOOR=2.36 CHARIOX_GLIBCXX_FLOOR=3.4.30 bash apps/kernel/slice-linux-docker/docker/check-prebuilt-glibc.sh target/release/chariox-kernel target/release/chariox-managed-bootstrap target/release/chariox-relay target/release/chariox-app-package target/release/chariox-app-wasm-worker target/release/chariox-app-node-worker \
          && profile_dir="release" \
          ;; \
        dev) \
          CHARIOX_NATIVE_DISPLAY_INCLUDE=/opt/chariox-display-codecs/include CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --features native-display --package chariox-kernel --bin chariox-kernel --bin chariox-managed-bootstrap \
          && CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --package chariox-relay --bin chariox-relay \
          && profile_dir="debug" \
          ;; \
        *) echo "unsupported runtime build profile: $CHARIOX_RUNTIME_BUILD_PROFILE" >&2; exit 2 ;; \
      esac \
      && if [ -n "${CHARIOX_SOURCE_COMMIT:-}" ]; then \
        actual_commit="$("target/$profile_dir/chariox-kernel" --source-commit)" \
        && [ "$actual_commit" = "$CHARIOX_SOURCE_COMMIT" ] \
        || { echo "built chariox-kernel --source-commit ($actual_commit) did not match CHARIOX_SOURCE_COMMIT ($CHARIOX_SOURCE_COMMIT)" >&2; exit 2; }; \
        printf '%s\n' "$actual_commit" > "target/$profile_dir/chariox-kernel.source-commit"; \
      fi \
      && install -m 0755 "target/$profile_dir/chariox-kernel" /opt/chariox-runtime-bin/chariox-kernel \
      && install -m 0755 "target/$profile_dir/chariox-relay" /opt/chariox-runtime-bin/chariox-relay \
      && install -m 0644 /opt/chariox-display-codecs/lib/libavcodec.so.61 /opt/chariox-runtime-lib/chariox/display-codecs/libavcodec.so.61 \
      && install -m 0644 /opt/chariox-display-codecs/lib/libavutil.so.59 /opt/chariox-runtime-lib/chariox/display-codecs/libavutil.so.59 \
      && install -m 0644 /opt/chariox-display-codecs/lib/libva.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libva.so.2 \
      && install -m 0644 /opt/chariox-display-codecs/lib/libva-drm.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libva-drm.so.2 \
      && install -m 0644 /opt/chariox-display-codecs/lib/libdrm.so.2 /opt/chariox-runtime-lib/chariox/display-codecs/libdrm.so.2 \
      && install -m 0644 /opt/chariox-display-codecs/lib/COPYING.LGPLv2.1 /opt/chariox-runtime-lib/chariox/display-codecs/COPYING.LGPLv2.1 \
      && install -m 0644 /opt/chariox-display-codecs/lib/COPYING.VAAPI-MIT /opt/chariox-runtime-lib/chariox/display-codecs/COPYING.VAAPI-MIT \
      && install -m 0644 /opt/chariox-display-codecs/lib/FFMPEG-NOTICE.txt /opt/chariox-runtime-lib/chariox/display-codecs/FFMPEG-NOTICE.txt; \
    fi

FROM node:22.17.1-bookworm@sha256:37ff334612f77d8f999c10af8797727b731629c26f2e83caa6af390998bdc49c AS cli-builder
# The artifact builder supplies the full, immutable repository checkout.
# Slice image builds consume the resulting prebuilt CLI from their signed context.
ARG TARGETARCH
WORKDIR /opt/chariox-source
RUN npm install --global bun@1.4.2 pnpm@9.15.0
RUN --mount=type=bind,from=cli-source,target=/src \
    case "${TARGETARCH:-$(uname -m)}" in \
      amd64|x86_64) cli_target="linux-x64"; expected_e_machine=62 ;; \
      arm64|aarch64) cli_target="linux-arm64"; expected_e_machine=183 ;; \
      *) echo "unsupported CLI target architecture: ${TARGETARCH:-$(uname -m)}" >&2; exit 2 ;; \
    esac \
    && cp -a /src/. . \
    && pnpm install --frozen-lockfile \
    && pnpm --filter @chariox/cli run build \
    && version="$(awk -F '"' '/^version = / {print $2; exit}' apps/kernel/Cargo.toml)" \
    && bun apps/cli/scripts/compile.mjs --target "$cli_target" --outfile /out/chariox --version "$version" \
    && node -e 'const fs=require("fs");const b=fs.readFileSync("/out/chariox");if(b.subarray(0,4).toString("hex")!=="7f454c46"||b.readUInt16LE(18)!==Number(process.argv[1])){console.error("unexpected CLI ELF machine:", b.readUInt16LE(18), "expected:", process.argv[1]);process.exit(1)}' "$expected_e_machine" \
    && test "$(/out/chariox --version)" = "chariox $version"

FROM scratch AS managed-release-artifacts
COPY --from=cli-builder /out/chariox /chariox
COPY --from=rust-builder /opt/chariox-source/target/release/chariox-kernel /chariox-kernel
# Recorded by running the kernel inside this Linux build, so the caller never executes the Linux binary.
COPY --from=rust-builder /opt/chariox-source/target/release/chariox-kernel.source-commit /chariox-kernel.source-commit
COPY --from=rust-builder /opt/chariox-source/target/release/chariox-managed-bootstrap /chariox-managed-bootstrap
COPY --from=rust-builder /opt/chariox-source/target/release/chariox-relay /chariox-relay
COPY --from=rust-builder /opt/chariox-source/target/release/chariox-app-package /chariox-app-package
COPY --from=rust-builder /opt/chariox-source/target/release/chariox-app-wasm-worker /chariox-app-wasm-worker
COPY --from=rust-builder /opt/chariox-source/target/release/chariox-app-node-worker /chariox-app-node-worker
COPY --from=ffmpeg-builder /opt/chariox-display-codecs/lib/libavcodec.so.61 /libavcodec.so.61
COPY --from=ffmpeg-builder /opt/chariox-display-codecs/lib/libavutil.so.59 /libavutil.so.59
COPY --from=ffmpeg-builder /opt/chariox-display-codecs/lib/libva.so.2 /libva.so.2
COPY --from=ffmpeg-builder /opt/chariox-display-codecs/lib/libva-drm.so.2 /libva-drm.so.2
COPY --from=ffmpeg-builder /opt/chariox-display-codecs/lib/libdrm.so.2 /libdrm.so.2
COPY --from=ffmpeg-builder /opt/chariox-display-codecs/lib/COPYING.LGPLv2.1 /COPYING.LGPLv2.1
COPY --from=ffmpeg-builder /opt/chariox-display-codecs/lib/COPYING.VAAPI-MIT /COPYING.VAAPI-MIT
COPY --from=ffmpeg-builder /opt/chariox-display-codecs/lib/FFMPEG-NOTICE.txt /FFMPEG-NOTICE.txt

FROM node:26-bookworm-slim@sha256:367679cf9792759492a486e4aa4b421764d71a9546a6dae8aab81a99eb797b3e AS selkies-build
RUN apt-get update && apt-get install -y --no-install-recommends python3 python3-venv \
  && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY apps/kernel/slice-linux-docker/fetch-selkies.mjs apps/kernel/slice-linux-docker/selkies.lock.json ./
COPY apps/kernel/slice-linux-docker/selkies-build/ ./locks/
ARG TARGETARCH
RUN bash /build/locks/build.sh "$TARGETARCH"

FROM node:22-bookworm-slim@sha256:d649c27dae7ba0137b3cef5dd75baa422c08dc3d9e3fc0c23dfb172dc3cc6436

ENV DEBIAN_FRONTEND=noninteractive
ENV CHARIOX_SLICE_ROOT=/opt/chariox-slice
ENV CHARIOX_SLICE_DISPLAY_SERVER=Xorg
# Keep every libpulse client away from legacy runtime symlinks in durable home.
ENV PULSE_RUNTIME_PATH=/tmp/chariox-pulse-runtime
COPY --from=ca-bundle /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
RUN printf '%s\n' 'deb [check-valid-until=no] https://snapshot.debian.org/archive/debian/20260701T000000Z bookworm main' > /etc/apt/sources.list \
  && rm -f /etc/apt/sources.list.d/debian.sources \
  && apt-get -o Acquire::Check-Valid-Until=false update \
  && apt-get install -y --no-install-recommends --allow-downgrades \
    at-spi2-core \
    bash \
    bubblewrap \
    build-essential \
    ca-certificates \
    chromium \
    chromium-driver \
    chromium-sandbox \
    curl \
    dbus \
    fonts-dejavu \
    fonts-liberation \
    fonts-noto-cjk \
    fonts-noto-color-emoji \
    gh \
    git \
    jq \
    libdbus-1-dev \
    libdrm2 \
    libegl1 \
    libgbm1 \
    libpixman-1-0 \
    libpulse0 \
    libseccomp-dev \
    libssl3=3.0.20-1~deb12u1 \
    libssl-dev \
    libva2 \
    libva-drm2 \
    libva-x11-2 \
    libwayland-server0 \
    libxkbcommon0 \
    libxdamage1 \
    libxcomposite1 \
    libxtst6 \
    lsof \
    mousepad \
    novnc \
    openbox \
    pkg-config \
    procps \
    protobuf-compiler \
    pulseaudio \
    python3 \
    python3-cairo \
    python3-gi \
    python3-venv \
    python3-pil \
    python3-pyatspi \
    python3-xlib \
    screen \
    scrot \
    socat \
    tesseract-ocr \
    tesseract-ocr-deu \
    tesseract-ocr-eng \
    tint2 \
    unzip \
    websockify \
    x11vnc \
    x11-utils \
    x11-xserver-utils \
    xclip \
    xdotool \
    xfce4-terminal \
    xterm \
    xvfb \
    xserver-xorg-core \
    xserver-xorg-video-dummy \
    xcvt \
    zstd \
  && update-alternatives --set x-terminal-emulator /usr/bin/xfce4-terminal.wrapper \
  && test -x /usr/bin/x-terminal-emulator \
  && rm -rf /var/lib/apt/lists/*

COPY scripts/check-process-sampler.mjs /usr/local/lib/chariox/check-process-sampler.mjs
RUN node /usr/local/lib/chariox/check-process-sampler.mjs

# Nested Docker cannot write an unprivileged uid_map on every host. The
# setuid helper only sets up Bubblewrap's namespace and drops its caps
# before the provider starts. Slice launches select the supported Bubblewrap
# path through managed-provider-bwrap; the provisioner probes that wrapper.
RUN chmod 4755 /usr/bin/bwrap

RUN --mount=type=bind,source=apps/kernel/slice-linux-docker/docker/managed-provider-seccomp.c,target=/tmp/managed-provider-seccomp.c \
    mkdir -p /usr/local/libexec/chariox \
  && cc -O2 -Wall -Wextra -Werror /tmp/managed-provider-seccomp.c -lseccomp -o /tmp/managed-provider-seccomp \
  && /tmp/managed-provider-seccomp /usr/local/libexec/chariox/managed-provider-seccomp.bpf \
  && chmod 0444 /usr/local/libexec/chariox/managed-provider-seccomp.bpf
COPY --chmod=0555 apps/kernel/slice-linux-docker/docker/managed-provider-bwrap.sh /usr/local/libexec/chariox/managed-provider-bwrap

RUN --mount=type=bind,from=selkies-build,source=/out,target=/tmp/selkies-package \
    --mount=type=bind,source=apps/kernel/slice-linux-docker/selkies-runtime.requirements.txt,target=/tmp/selkies-requirements.txt \
    python3 -m venv --system-site-packages /opt/chariox-selkies \
  && /opt/chariox-selkies/bin/pip install --no-cache-dir --only-binary=:all: \
    --require-hashes --requirement /tmp/selkies-requirements.txt \
  && /opt/chariox-selkies/bin/pip install --no-cache-dir --no-index --no-deps \
    /tmp/selkies-package/selkies-*.whl /tmp/selkies-package/wheels/*.whl \
  && /opt/chariox-selkies/bin/pip check \
  && mkdir -p /usr/share/doc/chariox-selkies \
  && cp -a /tmp/selkies-package/licenses/. /usr/share/doc/chariox-selkies/ \
  && cp /tmp/selkies-requirements.txt /usr/share/doc/chariox-selkies/python-requirements.txt
ENV CHARIOX_SLICE_SELKIES_BIN=/opt/chariox-selkies/bin/selkies
RUN /opt/chariox-selkies/bin/python -c 'import pyatspi; from gi.repository import Atspi'
RUN --mount=type=bind,source=apps/kernel/slice-linux-docker/docker,target=/tmp/chariox-slice-runtime-tests \
    PYTHONDONTWRITEBYTECODE=1 /opt/chariox-selkies/bin/python -m unittest discover \
      -s /tmp/chariox-slice-runtime-tests -p 'test_*.py'
COPY apps/kernel/slice-linux-docker/owned_process_signals.py /opt/chariox-slice/owned_process_signals.py
COPY apps/kernel/slice-linux-docker/docker/runtime-process-owner.py /opt/chariox-slice/runtime-process-owner.py
COPY apps/kernel/slice-linux-docker/docker/slice-selkies.py \
     apps/kernel/slice-linux-docker/docker/slice-selkies-stream.py \
     apps/kernel/slice-linux-docker/docker/selkies_viewers.py /opt/chariox-slice/

WORKDIR /opt/chariox-toolchain
COPY apps/kernel/slice-linux-docker/toolchain/package.json apps/kernel/slice-linux-docker/toolchain/package-lock.json ./
COPY deploy/runtime-release/provider-versions.env ./
RUN . ./provider-versions.env \
  && npm_config_cache=/tmp/chariox-npm-cache npm ci --omit=dev \
  && test "$(node_modules/.bin/codex --version)" = "codex-cli ${CHARIOX_CODEX_VERSION}" \
  && test "$(node_modules/.bin/opencode --version)" = "${CHARIOX_OPENCODE_VERSION}" \
  && test "$(node_modules/.bin/claude --version)" = "${CHARIOX_CLAUDE_VERSION} (Claude Code)" \
  && test "$(node_modules/.bin/pnpm --version)" = "11.22.0" \
  && rm -rf /tmp/chariox-npm-cache /root/.npm
ENV PATH=/opt/chariox-toolchain/node_modules/.bin:/usr/local/bin:/usr/local/sbin:/usr/sbin:/usr/bin:/sbin:/bin

RUN groupadd --gid 1001 slice \
  && useradd --uid 1001 --gid 1001 -m -s /bin/bash slice \
  && mkdir -p /opt/chariox-slice/bin /opt/chariox-slice/logs \
  && chown -R slice:slice /opt/chariox-slice

COPY --from=rust-builder --chown=slice:slice /opt/chariox-runtime-bin/ /opt/chariox-slice/bin/
COPY --from=rust-builder --chown=slice:slice /opt/chariox-runtime-lib/ /opt/chariox-slice/lib/
COPY --chmod=0555 apps/kernel/slice-linux-docker/docker/check-runtime.sh /opt/chariox-slice/check-runtime.sh
RUN /opt/chariox-slice/check-runtime.sh
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-cdp.mjs /opt/chariox-slice/browser-cdp.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/install-display-codec.py apps/kernel/slice-linux-docker/docker/display-codec-pin.json /opt/chariox-slice/
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-actions.mjs /opt/chariox-slice/browser-controller-actions.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-capture.mjs /opt/chariox-slice/browser-controller-capture.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-web-bot-auth.mjs /opt/chariox-slice/browser-controller-web-bot-auth.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-input.mjs /opt/chariox-slice/browser-controller-input.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-notes.mjs /opt/chariox-slice/browser-controller-notes.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-focus-world.mjs /opt/chariox-slice/browser-focus-world.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-cursor.mjs /opt/chariox-slice/browser-controller-cursor.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-cdp.mjs /opt/chariox-slice/browser-controller-cdp.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-submit-outcome.mjs /opt/chariox-slice/browser-submit-outcome.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/selkies-capture.py /opt/chariox-slice/selkies-capture.py
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-resources.mjs /opt/chariox-slice/browser-controller-resources.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-response-bodies.mjs apps/kernel/slice-linux-docker/docker/browser-memory.mjs apps/kernel/slice-linux-docker/docker/browser-renderer-recovery.mjs /opt/chariox-slice/
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/linux-browser-user.mjs /opt/chariox-slice/linux-browser-user.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/linux-owned-desktop.mjs /opt/chariox-slice/linux-owned-desktop.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-capture-presentation.mjs \
     apps/kernel/slice-linux-docker/docker/desktop-applications.mjs \
     apps/kernel/slice-linux-docker/docker/desktop-applications.py \
     apps/kernel/slice-linux-docker/docker/room-desktop-environment.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-closed.mjs \
     /opt/chariox-slice/
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-cookie-fence.mjs /opt/chariox-slice/browser-controller-cookie-fence.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-dialogs.mjs /opt/chariox-slice/browser-controller-dialogs.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-compatibility.mjs /opt/chariox-slice/browser-controller-compatibility.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-bar.mjs /opt/chariox-slice/browser-controller-bar.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-events.mjs /opt/chariox-slice/browser-controller-events.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-page-permissions.mjs \
     apps/kernel/slice-linux-docker/docker/browser-page-permission-shim.mjs \
     apps/kernel/slice-linux-docker/docker/browser-password-capture.mjs \
     apps/kernel/slice-linux-docker/docker/browser-password-capture-shim.mjs \
     apps/kernel/slice-linux-docker/docker/browser-page-fonts.mjs \
     apps/kernel/slice-linux-docker/docker/browser-page-font-recorder.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-downloads.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-upload.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-node-ref.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-screenshot-region.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-save.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-workspace-file.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-payment.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-wait.mjs /opt/chariox-slice/
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-files.mjs /opt/chariox-slice/browser-controller-files.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-artifacts.mjs /opt/chariox-slice/browser-controller-artifacts.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-image.mjs /opt/chariox-slice/browser-controller-image.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-protection-regions.mjs /opt/chariox-slice/browser-protection-regions.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/kernel-browser-pixels.mjs /opt/chariox-slice/kernel-browser-pixels.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/kernel-browser-geometry.mjs /opt/chariox-slice/kernel-browser-geometry.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/kernel-browser-timing.mjs /opt/chariox-slice/kernel-browser-timing.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-upload-staging.mjs /opt/chariox-slice/browser-controller-upload-staging.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-upload-store.py /opt/chariox-slice/browser-upload-store.py
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-lifecycle.py /opt/chariox-slice/browser-lifecycle.py
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-frames.mjs /opt/chariox-slice/browser-controller-frames.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-history.mjs /opt/chariox-slice/browser-controller-history.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-permissions.mjs /opt/chariox-slice/browser-controller-permissions.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-snapshot.mjs /opt/chariox-slice/browser-controller-snapshot.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller.mjs /opt/chariox-slice/browser-controller.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-page-display.mjs /opt/chariox-slice/browser-controller-page-display.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-controller-room-card-region.mjs /opt/chariox-slice/browser-controller-room-card-region.mjs
COPY --chown=slice:slice apps/browser-session-import/chrome-cookie-batch.mjs /opt/chariox-slice/browser-session-import/chrome-cookie-batch.mjs
COPY --chown=slice:slice apps/browser-session-import/controller-cookie-import.mjs /opt/chariox-slice/browser-session-import/controller-cookie-import.mjs
COPY --chown=slice:slice apps/browser-session-import/cookie-import-completion.mjs /opt/chariox-slice/browser-session-import/cookie-import-completion.mjs
COPY --chown=slice:slice apps/browser-session-import/cookie-import-journal.mjs /opt/chariox-slice/browser-session-import/cookie-import-journal.mjs
COPY --chown=slice:slice apps/browser-session-import/cookie-import-transaction.mjs /opt/chariox-slice/browser-session-import/cookie-import-transaction.mjs
COPY --chown=slice:slice apps/browser-session-import/production-destination.mjs /opt/chariox-slice/browser-session-import/production-destination.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/managed-provider-isolation-probe.mjs /opt/chariox-slice/managed-provider-isolation-probe.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/public-runtime-diagnostics.mjs /opt/chariox-slice/public-runtime-diagnostics.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/managed-provider-isolation-probe-wrapper.sh /opt/chariox-slice/managed-provider-isolation-probe-wrapper.sh
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/provider-port-bridge.mjs /opt/chariox-slice/provider-port-bridge.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/slice-screen.sh /opt/chariox-slice/slice-screen.sh
COPY apps/kernel/slice-linux-docker/docker/xorg-dummy.conf /opt/chariox-slice/xorg-dummy.conf
COPY apps/kernel/slice-linux-docker/docker/canonical-display.py /opt/chariox-slice/canonical-display.py
COPY apps/kernel/slice-linux-docker/docker/canonical_vnc.py /opt/chariox-slice/canonical_vnc.py
COPY apps/kernel/slice-linux-docker/docker/browser-controller-display.mjs /opt/chariox-slice/browser-controller-display.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/tint2rc /opt/chariox-slice/tint2rc
# MP-08 / MP-11: shared native Computer adapter and typed-refusal assets.
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/native-keyboard-channel.mjs apps/kernel/slice-linux-docker/docker/native-computer.mjs apps/kernel/slice-linux-docker/docker/native-computer.py apps/kernel/slice-linux-docker/docker/native-accessibility.mjs apps/kernel/slice-linux-docker/docker/room-native-accessibility.mjs apps/kernel/slice-linux-docker/docker/kernel-browser-refusal.mjs apps/kernel/slice-linux-docker/docker/native-accessibility.py apps/kernel/slice-linux-docker/docker/browser-desktop-protection.py apps/kernel/slice-linux-docker/docker/browser-protection-regions.mjs apps/kernel/slice-linux-docker/docker/linux-owned-process.mjs apps/kernel/slice-linux-docker/docker/linux-desktop-session.py apps/kernel/slice-linux-docker/docker/x11-text-keyboard.py apps/kernel/slice-linux-docker/docker/x11-keymap-fence.py /opt/chariox-slice/
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/native-clipboard.py apps/kernel/slice-linux-docker/docker/native-x11.py apps/kernel/slice-linux-docker/docker/native-input-destination.py /opt/chariox-slice/
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/native-fill-targets.py /opt/chariox-slice/native-fill-targets.py
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/slice-keyboard.py /opt/chariox-slice/slice-keyboard.py
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/slice-text-finder.py /opt/chariox-slice/slice-text-finder.py
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/slice-observation-mask.py apps/kernel/slice-linux-docker/docker/room-native-protection.py /opt/chariox-slice/
# MP-11: import the installed native helpers (not the bind-mounted source) so a missing sibling fails the build.
RUN cd / && PYTHONDONTWRITEBYTECODE=1 /usr/bin/python3 -c 'import importlib.util as u,sys; [(s:=u.spec_from_file_location(n.replace("-","_"),"/opt/chariox-slice/"+n+".py")).loader.exec_module(u.module_from_spec(s)) for n in sys.argv[1:]]' native-x11 native-clipboard native-accessibility slice-keyboard room-native-protection native-computer
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/browser-observation-regions.mjs /opt/chariox-slice/browser-observation-regions.mjs
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/start-providers.sh /opt/chariox-slice/start-providers.sh
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/start-runtime.sh /opt/chariox-slice/start-runtime.sh
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/validate-screen.sh /opt/chariox-slice/validate-screen.sh

RUN chmod +x /opt/chariox-slice/browser-cdp.mjs \
    /opt/chariox-slice/browser-controller-actions.mjs \
    /opt/chariox-slice/browser-controller-capture.mjs \
    /opt/chariox-slice/browser-controller-web-bot-auth.mjs \
    /opt/chariox-slice/browser-controller-input.mjs \
    /opt/chariox-slice/browser-focus-world.mjs \
    /opt/chariox-slice/browser-controller-cursor.mjs \
    /opt/chariox-slice/browser-controller-cdp.mjs \
    /opt/chariox-slice/browser-controller-resources.mjs \
    /opt/chariox-slice/browser-controller-cookie-fence.mjs \
    /opt/chariox-slice/browser-controller-dialogs.mjs \
    /opt/chariox-slice/browser-controller-compatibility.mjs \
    /opt/chariox-slice/browser-controller-bar.mjs \
    /opt/chariox-slice/browser-controller-events.mjs \
    /opt/chariox-slice/browser-controller-files.mjs \
    /opt/chariox-slice/browser-controller-upload-staging.mjs \
    /opt/chariox-slice/browser-controller-frames.mjs \
    /opt/chariox-slice/browser-controller-history.mjs \
    /opt/chariox-slice/browser-controller-permissions.mjs \
    /opt/chariox-slice/browser-controller-snapshot.mjs \
    /opt/chariox-slice/browser-controller.mjs \
    /opt/chariox-slice/browser-controller-page-display.mjs \
    /opt/chariox-slice/browser-controller-room-card-region.mjs \
    /opt/chariox-slice/managed-provider-isolation-probe.mjs \
    /opt/chariox-slice/managed-provider-isolation-probe-wrapper.sh \
    /opt/chariox-slice/provider-port-bridge.mjs \
    /opt/chariox-slice/slice-screen.sh \
    /opt/chariox-slice/start-providers.sh \
    /opt/chariox-slice/start-runtime.sh \
    /opt/chariox-slice/validate-screen.sh

# The licence texts of what is compiled into the binaries above.
COPY LICENSE THIRD_PARTY_LICENSES.md /usr/share/doc/chariox/
# And of Selkies, pixelflux and pcmflux with the libraries their packages contain.
COPY scripts/licensing/native/selkies.md scripts/licensing/native/x264.md scripts/licensing/native/ffmpeg.md /usr/share/doc/chariox-selkies/

ARG CHARIOX_RELAY_PEER_PROTOCOL_VERSION=unknown
ARG CHARIOX_RUNTIME_SOURCE_REVISION=unknown
ARG CHARIOX_SELKIES_VERSION=0.0.0.dev0
ARG CHARIOX_SELKIES_REVISION=3f87241fcd6abc44e205b22f6596e78ef4946670
LABEL io.chariox.relay-peer-protocol-version="${CHARIOX_RELAY_PEER_PROTOCOL_VERSION}"
LABEL io.chariox.runtime-source-revision="${CHARIOX_RUNTIME_SOURCE_REVISION}"
LABEL io.chariox.debian-snapshot="20260701T000000Z"
LABEL io.chariox.selkies-version="${CHARIOX_SELKIES_VERSION}"
LABEL io.chariox.selkies-source-revision="${CHARIOX_SELKIES_REVISION}"
LABEL io.chariox.selkies-license="MPL-2.0"
LABEL io.chariox.selkies-source="https://github.com/selkies-project/selkies/commit/${CHARIOX_SELKIES_REVISION}"

RUN printf '%s\n' "${CHARIOX_RUNTIME_SOURCE_REVISION}" > /opt/chariox-slice/runtime-source-revision

USER slice
EXPOSE 43119 43130 43140 43252 6080
WORKDIR /workspace
CMD ["sleep", "infinity"]

# MP-08/MP-10/MP-11: Room uses the kernel shared producer on its existing display.
COPY --chown=slice:slice apps/kernel/slice-linux-docker/docker/kernel-browser-cdp-pipe.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-background.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native-codec.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-chrome-window.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-page-geometry.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-compositor.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-contention.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-display-capture.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-display-credit.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-display-document.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-display-admission.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-display-regions.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-screencast-region.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-h264.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-direct-video.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-region-display.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-display.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-error-label.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-foreground.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-geometry.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-screenshot.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-header.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-history.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-host.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-payment.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-card-frame.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-card-region.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-card-verification.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-recovery.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-input.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-input-queue.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-held-press.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-held-keys.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-linux.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-macos.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror-observer.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror-resources.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror-sanitize.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror-styles.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-css.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-frames.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-fonts.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-font-subset.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-font-subset-worker.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-font-subset.wasm \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-observer.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-visited-links.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-regions.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-motion.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-cpu-governor.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native-credit.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native-pipe.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-window-geometry.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-resize.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native-readback.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native-tab-state.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-state-signal.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native-viewport.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native-windows.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native-worker.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-native.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-visible-page.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-page-display.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-layout-observer.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-owned-display.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-pixel-worker.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-pixels.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-policy.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-popup-evidence.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-identity.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-process.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-refiner.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-viewer-still.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-refusal.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-region-protection.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-sample-lane.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-shared-raster.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-sites.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-audio.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-tab-groups.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-tiles.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-timing.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-webcodecs.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-window-region.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-window-display.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-navigation-hold.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-media-layers.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-region-attestation.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-desktop-display.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-desktop-source.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-display-resumption.mjs \
     apps/kernel/slice-linux-docker/docker/kernel-browser-codec-protection.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-codec-protection.test.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-encoder.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-encoder.test.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-openh264.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-raster-damage.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-raster-damage.test.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-stripes.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-stripes.test.py \
     apps/kernel/slice-linux-docker/docker/kernel-browser-xshm.py \
     apps/kernel/slice-linux-docker/docker/kernel-desktop-protection.py \
     apps/kernel/slice-linux-docker/docker/kernel-desktop-protection.test.py \
     apps/kernel/slice-linux-docker/docker/room-shared-display.mjs \
     /opt/chariox-slice/

# MP-08/MP-10/MP-11: resolve the installed dependency graph, not the source tree.
# Missing transitive modules otherwise surface only when a user starts a Room.
RUN node --input-type=module -e 'await import("/opt/chariox-slice/browser-controller.mjs"); await import("/opt/chariox-slice/kernel-browser-host.mjs")'
