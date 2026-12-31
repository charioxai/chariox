<!-- SPDX-FileCopyrightText: Upstream authors named in each text -->
<!-- SPDX-License-Identifier: LicenseRef-Third-Party-Texts -->
Phone local speech library (downloaded on first use on ARM64 Linux phones)

On ARM64 Linux phones (Python 3.13), Chariox downloads the pinned wheels below
into private runtime state and invokes them out-of-process from Python workers
(dictation, wake word, and owner-voice check):

- k2-fsa/sherpa-onnx 2.0.4 (sherpa_onnx-2.0.4 and sherpa_onnx_core-2.0.4, Apache-2.0)
  Source: https://github.com/k2-fsa/sherpa-onnx/tree/v2.0.4
  Note: upstream sherpa-onnx v2.0.0 (PR #4055) removed espeak-ng and piper-phonemize
  from sherpa-onnx; the 2.0.4 wheels contain no espeak-ng code.
- onnxruntime (bundled in sherpa_onnx_core-2.0.4, MIT)
  Source: https://github.com/microsoft/onnxruntime
- alsa-lib / libasound 2.0.0 (libasound-eeac1cd9.so.2.0.0 bundled in sherpa_onnx-2.0.4,
  LGPL-2.1-or-later)
  Source: https://github.com/alsa-project/alsa-lib and https://www.alsa-project.org
- NumPy 2.5.5 (BSD-3-Clause)
  Source: https://github.com/numpy/numpy/tree/v2.5.5

Written source and relinking notice (LGPL-2.1-or-later Section 6):
libasound.so.2.0.0 is loaded dynamically from sherpa_onnx.libs/ in the unpacked
wheel directory and may be replaced with a user-modified LGPL-2.1 build. Complete
corresponding source code is available from https://github.com/alsa-project/alsa-lib
and upon written request for at least three years from distribution for any image
that bundles the wheel. The full text of the GNU Lesser General Public License
Version 2.1 (LGPL-2.1-or-later) is reproduced in THIRD_PARTY_LICENSES.md.
