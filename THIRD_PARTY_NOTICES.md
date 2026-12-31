<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Third-party notices

Keep the original licence and copyright notices with the material they cover.

Every release package carries [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md),
the texts for the Rust crates, npm packages and native code built into it. After a
dependency change, run `pnpm install --frozen-lockfile --force --ignore-scripts`
and `node scripts/licensing/third-party.mjs`. Built-in Apps carry their own list
inside the App package.

| Material | Local notices |
| --- | --- |
| Instrument Sans | [SIL Open Font License 1.1](packages/ui-shell/src/assets/fonts/OFL-InstrumentSans.txt) |
| Bitstream Vera Sans and Mono | [Bitstream Vera terms](packages/ui-shell/src/assets/fonts/Bitstream-Vera-LICENSE.txt) |
| Provider marks | [Sources and owners](packages/ui-shell/src/assets/providers/README.md) |
| Patched Mermaid and its colour dependency khroma | MIT in Mermaid's `LICENSE` and khroma 2.1.0's `license` |
| KaTeX and bundled math fonts | MIT in the KaTeX distribution's `LICENSE` |
| Electron | Keep Electron's `LICENSE` and Chromium's `LICENSES.chromium.html`, both in the `electron` package's `dist/`, with desktop distributions, together with Chariox's `LICENSE` and `THIRD_PARTY_LICENSES.md`. |
| OpenH264 | The kernel downloads Cisco's binary on first use. Its [terms](scripts/licensing/native/openh264.txt) must be shown wherever Chariox presents licences. |
| Bun | `chariox` and `chariox-setup` embed Bun, which links LGPL-2.0 JavaScriptCore. Its [notice](scripts/licensing/native/bun.md) links the source and explains relinking. |
| Patched ureq and its chunked transfer code | [MIT](patches/ureq/LICENSE-MIT) or [Apache 2.0](patches/ureq/LICENSE-APACHE), plus [chunked notices](patches/ureq/src/chunked/) |
| Amaro and SWC | [Amaro MIT and SWC Apache 2.0](apps/kernel/vendor/amaro/README.md) |
| HarfBuzz, WOFF2, Brotli, wasi-libc and libc++ | [Subsetter sources and licence files](apps/kernel/vendor/font-subset/README.md) |
| Browser fixture fonts | [Font notices](apps/kernel/slice-linux-docker/docker/fixtures/fonts/FONT-NOTICES.txt) and [Liberation OFL](apps/kernel/slice-linux-docker/docker/fixtures/fonts/LIBERATION-OFL.txt) |
| Chromium seccomp profile | [Apache 2.0](apps/kernel/slice-linux-docker/chromium-seccomp.LICENSE) |
| Look-alike letters in Mail's link check | [Unicode License 3.0](LICENSES/Unicode-3.0.txt); made from Unicode's `confusables.txt` (`apps/mail/ui/components/look-alikes.mjs`) |
| Vendored WASI definitions | [Sources](packages/app-wit/wit/deps/SOURCES.md) and [Apache 2.0 with LLVM exception](packages/app-wit/wit/deps/LICENSE) |
| Squeekboard keyboard layouts | [GPL-3.0-or-later](LICENSES/GPL-3.0-or-later.txt); derived from Purism `squeekboard` (`devices/linux-phone/bundle/lockdown/squeekboard/`). Keep in public OSS/BSP distributions only. |
| Phone display codecs | `apps/kernel/slice-linux-docker/display-codecs/build-ffmpeg.sh` builds LGPL-2.1 FFmpeg (`CONFIG_GPL=0`) and MIT libva/libdrm and ships `COPYING.LGPLv2.1`, `COPYING.VAAPI-MIT`, and `FFMPEG-NOTICE.txt`. |
| Out-of-process TTS (`Piper`, `sherpa-onnx`, `espeak-ng`) | Downloaded on first use and run strictly out-of-process (never linked into `chariox-kernel`). Linux & phone: [rhasspy/piper 2023.11.14-2](https://github.com/rhasspy/piper/tree/2023.11.14-2) (MIT) + `espeak-ng` ([GPL-3.0-or-later](LICENSES/GPL-3.0-or-later.txt), [source](https://github.com/espeak-ng/espeak-ng)). macOS: [k2-fsa/sherpa-onnx v1.13.8](https://github.com/k2-fsa/sherpa-onnx/tree/v1.13.8) (Apache-2.0) + `espeak-ng` commit `ed530aa113046142eb5115cf2fc9157854d0ffe1` & `espeak-ng-data` ([GPL-3.0-or-later](LICENSES/GPL-3.0-or-later.txt), [source](https://github.com/csukuangfj/espeak-ng/archive/ed530aa113046142eb5115cf2fc9157854d0ffe1.zip)). [Full notice and source offer](scripts/licensing/native/piper-espeak-ng.md); the kernel writes `COPYING.GPL-3.0-or-later.txt` and `THIRD_PARTY_SOURCE_OFFER.txt` beside the extracted runtime. |
| Phone speech library (`sherpa-onnx`, `alsa-lib`, `NumPy`) | Downloaded on first use on ARM64 Linux phones: [k2-fsa/sherpa-onnx 2.0.4](https://github.com/k2-fsa/sherpa-onnx/tree/v2.0.4) (Apache-2.0; `espeak-ng` removed in `v2.0.0`), bundled `alsa-lib` / `libasound` `2.0.0` ([LGPL-2.1-or-later](LICENSES/LGPL-2.1-or-later.txt), [source](https://github.com/alsa-project/alsa-lib)), and [NumPy 2.5.5](https://github.com/numpy/numpy/tree/v2.5.5) (BSD-3-Clause). [Full notice](scripts/licensing/native/sherpa-onnx-phone.md). |

Dependency checks cover the Cargo and pnpm workspaces. For packages with
multiple offers we use a permitted option, including BSD-3-Clause for ittapi
and Apache-2.0 for DOMPurify. For npm packages without licence metadata, we
check exact versions against the shipped texts: exif-parser 0.1.12 and khroma
2.1.0 (MIT), and qrcode-terminal 0.12.0 (Apache-2.0). Recheck the upstream text
on upgrade.

Third-party marks identify their respective products and remain the property
of their owners.
