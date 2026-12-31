// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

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

test('check_rpath_and_needed does not fail or miss DT_RUNPATH under pipefail when readelf output exceeds pipe buffer', () => {
  const runLargeReadelf = ({ includeRpath = true, includeRunpath = false, extraNeeded = null } = {}) => {
    const bash = `set -euo pipefail
output=/built
uname() { echo "x86_64"; }
readelf() {
  ${includeRpath ? "echo ' 0x000000000000000f (RPATH)              Library rpath: [$ORIGIN]'" : ''}
  ${includeRunpath ? "echo ' 0x000000000000001d (RUNPATH)            Library runpath: [/tmp/forbidden]'" : ''}
  echo ' 0x0000000000000001 (NEEDED)             Shared library: [libc.so.6]'
  ${extraNeeded ? `echo ' 0x0000000000000001 (NEEDED)             Shared library: [${extraNeeded}]'` : ''}
  # Exceed the 64 KiB Linux pipe buffer so any readelf | grep -q hits SIGPIPE (141) deterministically.
  printf ' 0x000000006ffffff0 (VERSYM)             0x%064d\\n' {1..2048}
}
${Object.entries(LIBRARIES).map(([name, library]) => `${name}=${library}`).join('\n')}
${check}`
    return spawnSync('bash', ['-c', bash], { encoding: 'utf8' })
  }

  const ok = runLargeReadelf()
  assert.equal(ok.status, 0, `expected valid RPATH to pass even with >64KiB readelf output: ${ok.stderr}`)

  const badRunpath = runLargeReadelf({ includeRunpath: true })
  assert.equal(badRunpath.status, 1, 'expected forbidden DT_RUNPATH to be rejected even with >64KiB readelf output')
  assert.match(badRunpath.stderr, /must not carry DT_RUNPATH/)

  const missingRpath = runLargeReadelf({ includeRpath: false })
  assert.equal(missingRpath.status, 1, 'expected missing DT_RPATH=$ORIGIN to be rejected')
  assert.match(missingRpath.stderr, /missing DT_RPATH=\$ORIGIN/)

  const badNeeded = runLargeReadelf({ extraNeeded: 'libX11.so.6' })
  assert.equal(badNeeded.status, 1, 'expected unexpected DT_NEEDED to be rejected')
  assert.match(badNeeded.stderr, /unexpected DT_NEEDED 'libX11\.so\.6'/)
})

const libyuvScriptPath = fileURLToPath(new URL('../apps/kernel/slice-linux-docker/display-codecs/build-libyuv.sh', import.meta.url))
const libyuvScript = readFileSync(libyuvScriptPath, 'utf8')
const libyuvVerifyFn = libyuvScript.slice(libyuvScript.indexOf('verify_simd_symbols() {'), libyuvScript.indexOf('\nverify_simd_symbols "$output/lib/libyuv.a"'))
const libyuvLock = JSON.parse(readFileSync(new URL('../apps/kernel/slice-linux-docker/display-codecs/libyuv.lock.json', import.meta.url), 'utf8'))

test('libyuv lockfile pins revision, checksum, and matches THIRD_PARTY_LICENSES.md', () => {
  assert.match(libyuvLock.revision, /^[0-9a-f]{40}$/)
  assert.match(libyuvLock.sha256, /^[0-9a-f]{64}$/)
  assert.equal(libyuvLock.license, 'BSD-3-Clause')
  const notices = readFileSync(new URL('../THIRD_PARTY_LICENSES.md', import.meta.url), 'utf8')
  assert.match(notices, new RegExp(`^libyuv ${libyuvLock.version}, commit ${libyuvLock.revision} · BSD-3-Clause`, 'm'))
})

test('build-libyuv rejects a tampered tarball before extracting', () => {
  const folder = mkdtempSync(join(tmpdir(), 'chariox-libyuv-test-'))
  try {
    const fake = join(folder, 'bad.tar.gz')
    writeFileSync(fake, 'not-the-pinned-tarball\n')
    const res = spawnSync('bash', [libyuvScriptPath, '--output', join(folder, 'out'), '--tarball', fake], { encoding: 'utf8' })
    assert.notEqual(res.status, 0, 'tampered tarball must be refused')
    assert.match(res.stderr + res.stdout, /FAILED|did NOT match/)
  } finally {
    rmSync(folder, { recursive: true, force: true })
  }
})

test('build-libyuv SIMD verifier requires x64 AVX2/SSSE3 and arm64 NEON forms and rejects AVX in ScaleRowUp2_Linear_SSSE3', () => {
  const runVerify = (machine, symbols, disasm) => {
    const bash = `set -euo pipefail
version=${libyuvLock.version}
revision=${libyuvLock.revision}
nm() { printf '%s\\n' ${symbols.map(s => `'0000000000000000 T ${s}'`).join(' ')}; }
objdump() { cat <<'ASM'
${disasm}
ASM
}
${libyuvVerifyFn}
verify_simd_symbols /fake/libyuv.a ${machine}`
    return spawnSync('bash', ['-c', bash], { encoding: 'utf8' })
  }
  const x64All = [
    'ARGBToYRow_AVX2', 'ARGBToYRow_SSSE3', 'ARGBToUVRow_AVX2', 'ARGBToUVRow_SSSE3',
    'MergeUVRow_AVX2', 'MergeUVRow_SSE2', 'I422ToARGBRow_AVX2', 'I422ToARGBRow_SSSE3',
    'ScaleARGBFilterCols_SSSE3', 'ScaleARGBRowDown2_SSE2', 'ScaleARGBRowDown2Box_SSE2',
    'ScaleARGBRowDownEvenBox_SSE2', 'ScaleRowUp2_Linear_SSSE3',
  ]
  const goodDisasm = '0000 <ScaleRowUp2_Linear_SSSE3>:\n  10: packuswb %xmm2,%xmm0\n  14: movdqu %xmm0,(%rsi)\n'
  const badDisasm = '0000 <ScaleRowUp2_Linear_SSSE3>:\n  10: vpackuswb %xmm2,%xmm0,%xmm0\n  14: vmovdqu %xmm0,(%rsi)\n'
  const x64Ok = runVerify('x86_64', x64All, goodDisasm)
  assert.equal(x64Ok.status, 0, x64Ok.stderr)
  assert.match(x64Ok.stdout, /ok: ARGBToYRow_AVX2/)
  const x64Missing = runVerify('x86_64', x64All.filter(s => s !== 'ARGBToYRow_AVX2'), goodDisasm)
  assert.equal(x64Missing.status, 1)
  assert.match(x64Missing.stderr, /missing expected SIMD symbol 'ARGBToYRow_AVX2'/)
  const x64AvxBug = runVerify('x86_64', x64All, badDisasm)
  assert.equal(x64AvxBug.status, 1)
  assert.match(x64AvxBug.stderr, /ScaleRowUp2_Linear_SSSE3 still contains AVX/)
  const armAll = [
    'ARGBToYRow_NEON', 'ARGBToUVRow_NEON', 'MergeUVRow_NEON', 'I422ToARGBRow_NEON',
    'ScaleARGBFilterCols_NEON', 'ScaleARGBRowDown2_NEON', 'ScaleARGBRowDown2Box_NEON', 'ScaleARGBRowDownEvenBox_NEON',
  ]
  const armOk = runVerify('aarch64', armAll, '')
  assert.equal(armOk.status, 0, armOk.stderr)
  assert.match(armOk.stdout, /ok: I422ToARGBRow_NEON/)
  const armMissing = runVerify('aarch64', armAll.filter(s => s !== 'ScaleARGBFilterCols_NEON'), '')
  assert.equal(armMissing.status, 1)
  assert.match(armMissing.stderr, /missing expected SIMD symbol 'ScaleARGBFilterCols_NEON'/)
})

test('row 2883: build-ffmpeg configures fixed /usr and /etc paths, stages via DESTDIR, and rejects leaked temp paths', () => {
  assert.doesNotMatch(script, /--prefix="\$work\/stage"/, 'must not pass temporary staging path as --prefix')
  assert.doesNotMatch(script, /--extra-cflags=.*\$work|--extra-ldflags=.*\$work/, 'must not record temporary staging path in FFMPEG_CONFIGURATION')
  assert.match(script, /prefix=\/usr\nlibdir=\\\$\{prefix\}\/lib\nincludedir=\\\$\{prefix\}\/include/, 'libdrm.pc must use fixed /usr prefix')
  assert.match(script, /\.\/configure --prefix=\/usr \\\n\s+--sysconfdir=\/etc \\/, 'libva must configure with --prefix=/usr --sysconfdir=/etc')
  assert.match(script, /\.\/configure --prefix=\/usr "\$\{configure_flags\[@\]\}"/, 'ffmpeg must configure with --prefix=/usr')
  assert.match(script, /make DESTDIR="\$work\/stage" install/, 'staging installs must use DESTDIR')
  assert.match(script, /PKG_CONFIG_SYSROOT_DIR="\$work\/stage"/, 'pkg-config must resolve staged headers and libs via sysroot')
  assert.match(script, /CPATH="\$work\/stage\/usr\/include:\$work\/stage\/usr\/include\/libdrm"/, 'staged headers must pass via CPATH')
  assert.match(script, /LIBRARY_PATH="\$work\/stage\/usr\/lib"/, 'staged libs must pass via LIBRARY_PATH')

  const pathCheck = script.slice(
    script.indexOf("python3 -c 'import pathlib, sys; sys.exit(0 if b\"\\x00/etc/libva.conf\\x00\""),
    script.indexOf("grep -aFq 'libavcodec license: LGPL version 2.1 or later'"),
  )
  const runPathCheck = ({ libvaContent, avcodecContent }) => {
    const dir = mkdtempSync(join(tmpdir(), 'chariox-r2883-pathcheck-'))
    try {
      const libDir = join(dir, 'out', 'lib')
      spawnSync('mkdir', ['-p', libDir])
      for (const soname of Object.values(LIBRARIES)) {
        const body = soname === 'libva.so.2' ? libvaContent : soname === 'libavcodec.so.61' ? avcodecContent : '\0clean-binary\0'
        writeFileSync(join(libDir, soname), body)
      }
      const bash = `set -euo pipefail
work=/tmp/chariox-ffmpeg-build.TEST12
output=${join(dir, 'out')}
${Object.entries(LIBRARIES).map(([name, library]) => `${name}=${library}`).join('\n')}
${pathCheck}`
      return spawnSync('bash', ['-c', bash], { encoding: 'utf8' })
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  }

  // Pad past 128 KiB to ensure the check never triggers SIGPIPE under pipefail on large ELF files.
  const clean = runPathCheck({ libvaContent: '\0/etc/libva.conf\0' + 'A'.repeat(150_000), avcodecContent: '\0--prefix=/usr --sysconfdir=/etc\0' })
  assert.equal(clean.status, 0, clean.stderr)

  const badTmpConf = runPathCheck({ libvaContent: '\0/tmp/chariox-ffmpeg-build.TEST12/stage/etc/libva.conf\0', avcodecContent: '\0--prefix=/usr\0' })
  assert.equal(badTmpConf.status, 1, 'must reject temp libva.conf path')
  assert.match(badTmpConf.stderr, /missing exact \/etc\/libva\.conf sysconfdir/)

  const leakedAvcodec = runPathCheck({ libvaContent: '\0/etc/libva.conf\0', avcodecContent: '\0--extra-cflags=-I/tmp/chariox-ffmpeg-build.TEST12/stage/include\0' })
  assert.equal(leakedAvcodec.status, 1, 'must reject leaked temp build path in libavcodec')
  assert.match(leakedAvcodec.stderr, /embeds temporary build path/)
})
