<!-- SPDX-FileCopyrightText: Upstream authors named in each text -->
<!-- SPDX-License-Identifier: LicenseRef-Third-Party-Texts -->
Out-of-process local speech synthesis runtimes (downloaded on first use)

Chariox never links Piper, sherpa-onnx, or espeak-ng into chariox-kernel or any
Chariox library. On first local-voice use, the kernel downloads the pinned
standalone archive for the host platform and runs it in a separate child process
with COPYING.GPL-3.0-or-later.txt and THIRD_PARTY_SOURCE_OFFER.txt placed beside
the extracted binary.

1. Linux (x86_64, aarch64) and Linux phone (aarch64)
   - rhasspy/piper 2023.11.14-2 (MIT)
     Source: https://github.com/rhasspy/piper/tree/2023.11.14-2
   - rhasspy/piper-phonemize (MIT)
     Source: https://github.com/rhasspy/piper-phonemize
   - espeak-ng and espeak-ng-data (GPL-3.0-or-later)
     Source: https://github.com/rhasspy/espeak-ng and https://github.com/espeak-ng/espeak-ng
   - onnxruntime (MIT)
     Source: https://github.com/microsoft/onnxruntime

2. macOS (arm64, x86_64)
   - k2-fsa/sherpa-onnx v1.13.8 (Apache-2.0)
     Source: https://github.com/k2-fsa/sherpa-onnx/tree/v1.13.8
   - espeak-ng (GPL-3.0-or-later, commit ed530aa113046142eb5115cf2fc9157854d0ffe1,
     compiled into sherpa-onnx-offline-tts in v1.13.8) and espeak-ng-data
     (sha256 4135ccf82e1f40613491c0874d4945ae9e9c7840933d8e25a6f9e003d9ebf533)
     Source: https://github.com/csukuangfj/espeak-ng/archive/ed530aa113046142eb5115cf2fc9157854d0ffe1.zip
     and https://github.com/espeak-ng/espeak-ng
   - piper-phonemize (MIT, commit f3ff95afc03640bc1399e113e83361192a2fafb4)
     Source: https://github.com/csukuangfj/piper-phonemize/archive/f3ff95afc03640bc1399e113e83361192a2fafb4.zip
   - onnxruntime (MIT)
     Source: https://github.com/microsoft/onnxruntime

Written source offer (GPL-3.0-or-later Section 6(b)):
For any Chariox distribution or image that bundles these binaries, Chariox offers
to provide the complete corresponding machine-readable source code for the
GPL-3.0-or-later components above (and the build scripts used to compile them)
for at least three years from distribution, at no charge beyond the cost of
transfer, via https://github.com/charioxai/chariox or directly from the pinned
upstream source URLs listed above.

The full text of the GNU General Public License Version 3 (GPL-3.0-or-later)
accompanies this notice in LICENSES/GPL-3.0-or-later.txt and is reproduced below
in THIRD_PARTY_LICENSES.md.
