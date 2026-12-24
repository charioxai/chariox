// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import test from 'node:test'

const script = readFileSync(new URL('../apps/kernel/slice-linux-docker/display-codecs/build-ffmpeg.sh', import.meta.url), 'utf8')
const check = script.slice(script.indexOf('check_rpath_and_needed() {'), script.indexOf('grep -aFq "$va_drivers_path"'))
const LIBRARIES = { avcodec_soname: 'libavcodec.so.61', avutil_soname: 'libavutil.so.59', libva_soname: 'libva.so.2', libva_drm_soname: 'libva-drm.so.2', libdrm_soname: 'libdrm.so.2' }

/** Runs the script's own check. Every library needs libc; `library` also needs `extra`. */
function runCheck(machine, library, extra) {
  const bash = `set -euo pipefail
output=/built
uname() { echo "${machine}"; }
readelf() {
  echo ' 0x0f (RPATH) Library rpath: [$ORIGIN]'
  echo ' 0x01 (NEEDED) Shared library: [libc.so.6]'
  if [[ $2 == "/built/lib/${library}" ]]; then echo ' 0x01 (NEEDED) Shared library: [${extra}]'; fi
}
${Object.entries(LIBRARIES).map(([name, library]) => `${name}=${library}`).join('\n')}
${check}`
  return spawnSync('bash', ['-c', bash], { encoding: 'utf8' })
}

test('a display library may need the loader on arm64 and nowhere else', () => {
  for (const library of Object.values(LIBRARIES)) {
    const arm = runCheck('aarch64', library, 'ld-linux-aarch64.so.1')
    assert.equal(arm.status, 0, arm.stderr)
    for (const [machine, extra] of [['x86_64', 'ld-linux-x86-64.so.2'], ['x86_64', 'ld-linux-aarch64.so.1'], ['aarch64', 'ld-linux-armhf.so.3'], ['aarch64', 'libX11.so.6']]) {
      const refused = runCheck(machine, library, extra)
      assert.equal(refused.status, 1, `${library} with ${extra} on ${machine}`)
      assert.match(refused.stderr, new RegExp(`unexpected DT_NEEDED '${extra}' on ${library} `))
    }
  }
})
