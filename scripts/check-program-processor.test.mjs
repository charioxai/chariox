// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { armLevel, judge, x86Level } from './check-program-processor.mjs'

const script = fileURLToPath(new URL('./check-program-processor.mjs', import.meta.url))

test('instructions belong to the lowest processor level that has them', () => {
  // The first one is the instruction that ended the kernel (tracker 1136).
  assert.equal(x86Level('{vex} vpdpbusd', '%ymm1,%ymm2,%ymm0'), 'avxvnni')
  assert.equal(x86Level('vpdpbusd', '%zmm1,%zmm2,%zmm0'), 'avx512')
  assert.equal(x86Level('vpaddd', '%ymm17,%ymm2,%ymm0'), 'avx512')
  assert.equal(x86Level('vfmadd231ps', '%ymm1,%ymm2,%ymm0'), 'avx2')
  assert.equal(x86Level('shlx', '%rax,%rbx,%rcx'), 'avx2')
  assert.equal(x86Level('tdpbssd', '%tmm0,%tmm1,%tmm2'), 'amx')
  for (const [name, operands] of [['addps', '%xmm1,%xmm0'], ['verr', '%ax'], ['vmcall', ''], ['mov', '%rax,%rbx']]) assert.equal(x86Level(name, operands), null, name)
  assert.equal(armLevel('sdot', 'v0.4s, v1.16b, v2.16b', false), 'dotprod')
  assert.equal(armLevel('sdot', 'v0.4s, v1.16b, v2.16b', true), null, 'every Apple computer has it')
  assert.equal(armLevel('smmla', 'v0.4s, v1.16b, v2.16b', true), 'i8mm')
  assert.equal(armLevel('add', 'z0.s, z1.s, z2.s', false), 'sve')
  // What a build computer of GitHub has and a Raspberry Pi 4 has not; every Apple computer has these.
  for (const [name, operands, level] of [['ldaddal', 'w1, w2, [x0]', 'lse'], ['casal', 'x1, x2, [x0]', 'lse'], ['aese', 'v0.16b, v1.16b', 'crypto'], ['pmull', 'v0.1q, v1.1d, v2.1d', 'crypto'], ['fmla', 'v0.8h, v1.8h, v2.8h', 'fp16'], ['fcvtzs', 'w0, h0', 'fp16'], ['scvtf', 'h0, w1', 'fp16'], ['sqrdmlah', 'v0.4s, v1.4s, v2.4s', 'rdm'], ['ldapr', 'x0, [x1]', 'rcpc'], ['retaa', '', 'armv8.3']]) {
    assert.equal(armLevel(name, operands, false), level, name)
    assert.equal(armLevel(name, operands, true), null, `${name} on Apple`)
  }
  // The spelling of macOS.
  for (const [name, level] of [['bfcvtn.4h', 'bf16'], ['bfcvtn2.8h', 'bf16'], ['smmla.4s', 'i8mm']]) assert.equal(armLevel(name, 'v0, v1.4s', true), level, name)
  assert.equal(armLevel('fmopa', 'za0.s, p0/m, p1/m, z0.s, z1.s', true), 'sme')
  for (const [name, operands] of [['add', 'x0, x1, x2'], ['fcvt', 'h0, s1'], ['fcvtn', 'v0.4h, v1.4s'], ['scvtf', 'd0, w1'], ['pmull', 'v0.8h, v1.8b, v2.8b'], ['fadd', 'v0.4s, v1.4s, v2.4s'], ['ldar', 'x0, [x1]'], ['paciasp', ''], ['bl', '1234 <f>'], ['br', 'x16'], ['ldr', 'q0, [x1]']]) assert.equal(armLevel(name, operands, false), null, name)
})

test('a function is let through only where the processor is asked first', () => {
  assert.deepEqual(judge('ggml_vec_dot_q5_1_q8_1', ['avx2', 'avxvnni']), ['avx2', 'avxvnni'])
  assert.deepEqual(judge('speech_avxvnni__ggml_vec_dot_q5_1_q8_1', ['avx2', 'avxvnni']), [])
  assert.deepEqual(judge('speech_avx2__ggml_vec_dot_q5_1_q8_1', ['avx2', 'avxvnni']), ['avxvnni'], 'more than its variant may hold')
  assert.deepEqual(judge('speech_other__ggml_vec_dot_q5_1_q8_1', ['avx2']), ['avx2'], 'an unknown variant')
  assert.deepEqual(judge('ring_core_0_17_14__bn_mulx4x_mont', ['avx2']), [])
  assert.deepEqual(judge('ARGBToYRow_AVX2', ['avx2']), [])
  assert.deepEqual(judge('_RNvNtNtNtNtNtCs3GpnaDyeEpO_17compiler_builtins4math9libm_math4arch3x863fma12fma_with_fma', ['avx2']), [])
  assert.deepEqual(judge('_RNvNtNtNtNtNtCs3GpnaDyeEpO_17compiler_builtins4math9libm_math4arch3x863fma14fmaf_with_fma4', ['avx2']), [])
  assert.deepEqual(judge('_RNvNtNtNtNtNtCs3GpnaDyeEpO_17compiler_builtins4math9libm_math4arch3x863fma12fma_fallback', ['avx2']), ['avx2'], 'the way out for older processors must stay plain')
  assert.deepEqual(judge('ff_h264_idct_add_10_avx', ['avx2']), [])
  assert.deepEqual(judge('ff_h264_idct_add_10_sse2', ['avx2']), ['avx2'], 'the name promises an older processor')
  // FFmpeg 7.1.6 dotprod pair in libavcodec/aarch64/me_cmp_init_aarch64.c that omit the ff_ prefix.
  assert.deepEqual(judge('sse16_neon_dotprod', ['dotprod']), [])
  assert.deepEqual(judge('vsse_intra16_neon_dotprod', ['dotprod']), [])
  assert.deepEqual(judge('sse8_neon_dotprod', ['dotprod']), ['dotprod'], 'other names without ff_ must still fail')
  assert.deepEqual(judge('__aarch64_cas4_acq', ['lse']), [])
  assert.deepEqual(judge('_bn_mul4x_mont', ['sve']), [], 'letters, not an instruction')
  // The arm64 kernel: two loops of AWS-LC's SHA-3 and the second half of its gcm_ghash_v8, all behind a question to the processor.
  for (const name of ['Lsha3_keccak2_f1600_loop', 'Lsha3_keccak_f1600_alt_loop', 'gcm_ghash_v8_4x']) assert.deepEqual(judge(name, ['crypto']), [], name)
  assert.deepEqual(judge('Lsha3_keccak_f1600_loop', ['crypto']), ['crypto'], 'the way out for older processors must stay plain')
  // The speech library's own functions with such words in their names are not libyuv's.
  assert.deepEqual(judge('_Z28gemm_q4_b32_8x8_q8_0_lut_avxI14block_iq4_nlx8EviPfmPKvS3_iiDv4_x', ['avx2']), ['avx2'])
})

const x64Linux = process.platform === 'linux' && process.arch === 'x64'

test('a finished program is refused when one function needs the build computer', { skip: !x64Linux && 'compiles for Linux x86-64' }, () => {
  const folder = mkdtempSync(join(tmpdir(), 'program-processor-'))
  try {
    const plain = Array.from({ length: 120 }, (_, i) => `int f${i}(int a) { return a + ${i}; }`).join('\n')
    const sum = name => `__attribute__((target("avx2"))) void ${name}(int *a, const int *b) { for (int i = 0; i < 64; i++) a[i] += b[i] * 3; }`
    const check = (name, code) => {
      writeFileSync(join(folder, `${name}.c`), `${plain}\n${code}\nint main(void) { return 0; }\n`)
      execFileSync('cc', ['-O3', '-o', join(folder, name), join(folder, `${name}.c`)])
      return spawnSync(process.execPath, [script, join(folder, name)], { encoding: 'utf8' })
    }
    const good = check('good', sum('speech_avx2__sum'))
    assert.equal(good.status, 0, good.stderr)
    const bad = check('bad', sum('sum'))
    assert.equal(bad.status, 1)
    assert.match(bad.stderr, /^ {2}sum: \d+ × avx2, first: v/m)
    execFileSync('strip', [join(folder, 'good')])
    const nameless = spawnSync(process.execPath, [script, join(folder, 'good')], { encoding: 'utf8' })
    assert.equal(nameless.status, 1, 'a program without names proves nothing')
    assert.match(nameless.stderr, /no function names/)
  } finally { rmSync(folder, { recursive: true, force: true }) }
})

test('a Bun program, which has no names, must start on an emulated common processor', { skip: (!x64Linux || spawnSync('qemu-x86_64', ['--version']).error) && 'needs Linux x86-64 and qemu-user' }, () => {
  const folder = mkdtempSync(join(tmpdir(), 'program-processor-'))
  try {
    const check = (name, code) => {
      // The section that `bun build --compile` adds makes it a Bun program for the check.
      writeFileSync(join(folder, `${name}.c`), `__attribute__((section(".bun"), used)) char code[8] = {1};\nint main(void) { ${code} return 0; }\n`)
      execFileSync('cc', ['-o', join(folder, name), join(folder, `${name}.c`)])
      return spawnSync(process.execPath, [script, join(folder, name)], { encoding: 'utf8' })
    }
    const good = check('good', '')
    assert.equal(good.status, 0, good.stderr)
    assert.match(good.stdout, /good: starts on an emulated common processor/)
    const bad = check('bad', '__asm__("vpaddd %ymm1, %ymm2, %ymm0");')
    assert.equal(bad.status, 1)
    assert.match(bad.stderr, /does not start on a common processor \(Nehalem\)/)
  } finally { rmSync(folder, { recursive: true, force: true }) }
})

test('every release build checks everything it hands out before it is packed', () => {
  const workflow = readFileSync(new URL('../.github/workflows/release-bundle.yml', import.meta.url), 'utf8')
  const at = workflow.indexOf('- name: Check the programs run on other processors than this one')
  assert.ok(at > 0 && at < workflow.indexOf('run: tar -czf unsigned-'))
  // Nothing is put into the package after the check.
  assert.doesNotMatch(workflow.slice(at, workflow.indexOf('run: tar -czf unsigned-')), /(cp|mv|--outfile|--output) [^\n]*unsigned\//)
  const step = workflow.slice(at, workflow.indexOf('- name:', at + 10))
  assert.doesNotMatch(step, /\bif:/, 'on every platform')
  assert.match(step, /files=\(unsigned\/bin\/\*\)/)
  assert.match(step, /linux-\* \]\]; then[^]*display-codecs\/with-names\/\*/)
  const video = readFileSync(new URL('../apps/kernel/slice-linux-docker/display-codecs/build-ffmpeg.sh', import.meta.url), 'utf8')
  const handedOut = /for soname in (.+); do\n {2}cp -L/.exec(video)[1].match(/\$\w+/g)
  const named = /mkdir -p "\$output\/with-names"\ncp ([^]*?)"\$output\/with-names\/"/.exec(video)[1]
  for (const library of handedOut) assert.ok(named.includes(library), library)
})

test('the speech library is compiled for the common processor everywhere', () => {
  const config = readFileSync(new URL('../.cargo/config.toml', import.meta.url), 'utf8')
  for (const name of ['NATIVE', 'SSE42', 'AVX', 'AVX2', 'BMI2', 'FMA', 'F16C']) {
    assert.match(config, new RegExp(`^GGML_${name} = \\{ value = "OFF", force = true \\}$`, 'm'))
  }
  assert.match(config, /^CMAKE_PROJECT_ggml_INCLUDE = .*speech-processors\.cmake", relative = true, force = true/m)
})
