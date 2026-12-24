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
  assert.equal(armLevel('add', 'x0, x1, x2', false), null)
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

test('every release build checks all its programs before they are packed', () => {
  const workflow = readFileSync(new URL('../.github/workflows/release-bundle.yml', import.meta.url), 'utf8')
  const bins = /bins=\(([^)]+)\)/.exec(workflow)[1].split(' ')
  const at = workflow.indexOf('- name: Check the programs run on other processors than this one')
  assert.ok(at > workflow.indexOf('- name: Build the kernel, relay and helpers') && at < workflow.indexOf('run: tar -czf unsigned-'))
  const step = workflow.slice(at, workflow.indexOf('- name:', at + 10))
  assert.doesNotMatch(step, /\bif:/, 'on every platform')
  for (const bin of bins) assert.ok(step.includes(bin), bin)
})

test('the speech library is compiled for the common processor everywhere', () => {
  const config = readFileSync(new URL('../.cargo/config.toml', import.meta.url), 'utf8')
  for (const name of ['NATIVE', 'SSE42', 'AVX', 'AVX2', 'BMI2', 'FMA', 'F16C']) {
    assert.match(config, new RegExp(`^GGML_${name} = \\{ value = "OFF", force = true \\}$`, 'm'))
  }
  assert.match(config, /^CMAKE_PROJECT_ggml_INCLUDE = .*speech-processors\.cmake", relative = true, force = true/m)
})
