<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Third-party notices

Keep the original licence and copyright notices with the material they cover.

| Material | Local notices |
| --- | --- |
| Patched ureq and its chunked transfer code | [MIT](patches/ureq/LICENSE-MIT) or [Apache 2.0](patches/ureq/LICENSE-APACHE), plus [chunked notices](patches/ureq/src/chunked/) |
| Amaro and SWC | [Amaro MIT and SWC Apache 2.0](apps/kernel/vendor/amaro/README.md) |
| HarfBuzz, WOFF2, Brotli, wasi-libc and libc++ | [Subsetter sources and licence files](apps/kernel/vendor/font-subset/README.md) |
| Browser fixture fonts | [Font notices](apps/kernel/slice-linux-docker/docker/fixtures/fonts/FONT-NOTICES.txt) and [Liberation OFL](apps/kernel/slice-linux-docker/docker/fixtures/fonts/LIBERATION-OFL.txt) |
| Chromium seccomp profile | [Apache 2.0](apps/kernel/slice-linux-docker/chromium-seccomp.LICENSE) |
| Vendored WASI definitions | [Sources](packages/app-wit/wit/deps/SOURCES.md) and [Apache 2.0 with LLVM exception](packages/app-wit/wit/deps/LICENSE) |

Dependency checks cover the Cargo and pnpm workspaces. For packages with
multiple offers we use a permitted option, including BSD-3-Clause for ittapi
and Apache-2.0 for DOMPurify. The legacy npm manifests for exif-parser 0.1.12
and qrcode-terminal 0.12.0 are checked by exact version against their MIT
and Apache-2.0 terms respectively. Recheck the upstream text on upgrade.

Third-party marks identify their respective products and remain the property
of their owners.
