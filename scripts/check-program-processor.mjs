#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Looks at finished programs: do they run on every computer of their architecture, or only on ones like the build computer?
//   node scripts/check-program-processor.mjs PROGRAM...
// A program built for one processor ends with "invalid opcode" elsewhere, and no test on the build computer shows it (tracker 1136).
// So every function with instructions above the common level (x86-64: nothing from AVX on; arm64: no dot products, matrix or
// scalable-vector instructions) must be one that runs only after the processor was asked: a speech_<variant>__ function
// (apps/kernel/speech), whose own level is checked too, or one of the libraries in ASKS_FIRST.
import { execFile, spawn } from 'node:child_process'
import { availableParallelism } from 'node:os'
import { basename } from 'node:path'
import { createInterface } from 'node:readline'
import { pathToFileURL } from 'node:url'
import { promisify } from 'node:util'

const run = promisify(execFile)

/** What x86 instructions belong to: the lowest level that has them, or null for the common level. Order matters. */
export function x86Level(name, operands) {
  if (/^(tile|ldtilecfg|sttilecfg|tdp)/.test(name)) return 'amx'
  if (/%zmm|%k[0-7]\b|\{%k|%[xy]mm(1[6-9]|2\d|3[01])\b|\{rn|\{evex\}/.test(operands)) return 'avx512'
  if (/\{vex\}/.test(name)) return 'avxvnni'
  if (/^(vpdp|vpternlog|vpopcnt|vpermi2|vpermt2|vpmull?q|vpmadd52|vdpbf16|vcvtne|vrndscale|vreduce|vrange|vfpclass|vmovdq[ua](8|16|32|64)\b|vp(and|andn|or|xor)[dq]\b|vextract[fi](32|64)|vinsert[fi](32|64)|vbroadcast[fi](32|64)|vshuf[fi](32|64)|valign|vpror|vprol|vpsra(v|)q\b|vpabsq|vp(min|max)[su]q|vpcompress|vpexpand|vpconflict|vplzcnt|vgetexp|vgetmant|vscalef|vfixupimm|vpermb|vpermw|vdbpsadbw)/.test(name)) return 'avx512'
  if (/^v(err|erw|m(call|clear|func|launch|load|mcall|ptrld|ptrst|read|resume|run|save|write|xoff|xon))/.test(name)) return null
  if (/^v[a-z]/.test(name) || /%ymm/.test(operands)) return 'avx2'
  if (/^(mulx|rorx|sarx|shlx|shrx|pdep|pext|andn|bextr|bzhi|blsr|blsi|blsmsk)[lq]?$/.test(name)) return 'avx2'
  return null
}

/** The same for arm64. macOS programs may use dot products: every Apple computer with this architecture has them. */
export function armLevel(name, operands, apple) {
  if (/^(smstart|smstop|rdsvl|zero|ldr|str)$/.test(name) && /\bza\b/.test(operands)) return 'sme'
  if (/^(smstart|smstop)$/.test(name)) return 'sme'
  if (/\bz\d+\.[bhsdq]\b|\bp\d+\/[mz]\b/.test(operands) || /^(ptrue|whilel|rdvl|cntb|cnth|cntw|cntd)/.test(name)) return 'sve'
  if (/^(smmla|ummla|usmmla|usdot|sudot|bfdot|bfmmla|bfmlal|bfcvt)/.test(name)) return 'i8mm'
  if (!apple && /^(sdot|udot)$/.test(name)) return 'dotprod'
  return null
}

/** What each speech variant may hold; it is chosen only on a computer that has it. */
const VARIANTS = {
  sse42: [],
  avx2: ['avx2'],
  avxvnni: ['avx2', 'avxvnni'],
  avx512: ['avx2', 'avx512'],
  avx512bf16: ['avx2', 'avx512'],
}

/** Libraries that ask the processor at run time before they enter these functions. A new line needs the place where it asks. */
const ASKS_FIRST = [
  // AWS-LC: OPENSSL_cpuid_setup fills OPENSSL_ia32cap_P; every assembly dispatcher reads it. The names without prefix are its local labels.
  /^aws_lc_\d/,
  /^L(curve25519_x25519|edwards25519_|mld_|mlk_|p(256|384|521)_|sha3_keccak4)/,
  /^(_aesni_ctr32_(ghash_)?6x|__bn_(postx4x_internal|sqrx8x_reduction)|(__)?ecp_nistz256_(ord_)?((mul|sqr)_montx|avx2_select_w\d)|mulx4x_internal|chacha20_poly1305_(open|seal)_avx2|(skip_)?iv_len_12_init_IV)$/,
  // ring: cpu::features().
  /^ring_core_\d/,
  // libyuv: TestCpuFlag before each row function; the name says what the function needs.
  /^[A-Z][A-Za-z0-9_]*_(AVX\w*|ERMS|F16C|NEON_DotProd|NEON_I8MM|SVE\w*|SME\w*)$/,
  // Rust crates with is_x86_feature_detected! or cpufeatures in front of their #[target_feature] functions.
  /^_R\w*?(11rand_chacha|8chacha20|16curve25519_dalek|6memchr|12aho_corasick|4sha2|9bytecount|8httparse|12simd_adler32|6argon2)/,
  // Rust's own fused multiply-add: fma::initializer asks with cpuid at the first call.
  /^_R\w*17compiler_builtins\w*4arch3x863fma1[2-4]fmaf?_with_fma4?$/,
  // The standard library's own wrappers of single instructions, called by the functions above.
  /^_R\w*9core_arch3x86/,
]

export function judge(name, levels) {
  const variant = /^speech_([a-z0-9]+)__/.exec(name)?.[1]
  if (variant) return VARIANTS[variant] ? levels.filter(level => !VARIANTS[variant].includes(level)) : levels
  return ASKS_FIRST.some(pattern => pattern.test(name)) ? [] : levels
}

async function functions(program) {
  const { stdout } = await run('nm', ['-n', '--defined-only', program], { maxBuffer: 2 ** 31 - 1 })
  const starts = []
  for (const line of stdout.split('\n')) {
    const match = /^([0-9a-f]+) [tTwWiu] /.exec(line)
    if (match) starts.push(Number.parseInt(match[1], 16))
  }
  return starts
}

/** Reads one stretch of the program and returns Map function -> Map level -> [count, first instruction]. */
function readStretch(program, arch, apple, from, to) {
  const wide = arch === 'x86_64'
    ? '^[0-9a-f]+ <|\t(\\{?v|tile|tdp|mulx|rorx|sarx|shlx|shrx|pdep|pext|andn|bextr|bzhi|bls)|%[yz]mm'
    : '^[0-9a-f]+ <|\t([su]dot|[su]mmla|us|su|bf|smst|rdvl|cnt|ptrue|whilel)|z[0-9]+\\.[bhsdq]|p[0-9]+/[mz]'
  const found = new Map()
  return new Promise((resolve, reject) => {
    const dump = spawn(process.env.OBJDUMP ?? 'objdump', ['-d', '--no-show-raw-insn', `--start-address=${from}`, ...(to ? [`--stop-address=${to}`] : []), program], { stdio: ['ignore', 'pipe', 'inherit'] })
    const lines = spawn('grep', ['-E', wide], { stdio: [dump.stdout, 'pipe', 'inherit'], env: { ...process.env, LC_ALL: 'C' } })
    dump.stdout.destroy()
    let current = null
    let seen = 0
    createInterface({ input: lines.stdout }).on('line', line => {
      const head = /^[0-9a-f]+ <(.+)>:$/.exec(line)
      // Mach-O puts one underscore before every name.
      if (head) { current = apple ? head[1].replace(/^_/, '') : head[1]; seen += 1; return }
      const [, instruction = ''] = /^\s*[0-9a-f]+:\s+(.*)$/.exec(line) ?? []
      const [, name = '', operands = ''] = /^((?:\{vex\} |\{evex\} )?[a-z0-9.]+)\s*(.*)$/.exec(instruction) ?? []
      const level = arch === 'x86_64' ? x86Level(name, operands) : armLevel(name, operands, apple)
      if (!level || current === null) return
      const levels = found.get(current) ?? found.set(current, new Map()).get(current)
      const entry = levels.get(level) ?? levels.set(level, [0, instruction.trim()]).get(level)
      entry[0] += 1
    })
    let open = 2
    const done = code => { if (code) reject(new Error(`cannot read ${program}`)); else if (--open === 0) resolve({ found, seen }) }
    dump.on('error', reject).on('close', done)
    lines.on('error', reject).on('close', done)
  })
}

export async function checkProgram(program) {
  const kind = (await run('file', ['-bL', program])).stdout
  const arch = /x86-64|x86_64/.test(kind) ? 'x86_64' : /aarch64|arm64/i.test(kind) ? 'arm64' : null
  if (!arch) return { problems: [`not a program for x86-64 or arm64: ${kind.trim()}`], functions: 0 }
  const starts = await functions(program)
  // Without names nobody can say which function asks first.
  if (starts.length < 100) return { problems: ['has no function names; check it before it is stripped'], functions: 0 }
  const parts = Math.max(1, Math.min(availableParallelism(), 16))
  const cuts = [...new Set(Array.from({ length: parts }, (_, i) => starts[Math.floor(i * starts.length / parts)]))]
  const stretches = await Promise.all(cuts.map((from, i) => readStretch(program, arch, /Mach-O/.test(kind), from, cuts[i + 1])))
  const problems = []
  let seen = 0
  for (const stretch of stretches) {
    seen += stretch.seen
    for (const [name, levels] of stretch.found) {
      for (const level of judge(name, [...levels.keys()])) {
        const [count, first] = levels.get(level)
        problems.push(`${name}: ${count} × ${level}, first: ${first}`)
      }
    }
  }
  return { problems: problems.sort(), functions: seen }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const programs = process.argv.slice(2)
  if (!programs.length) { console.error('usage: node scripts/check-program-processor.mjs PROGRAM...'); process.exit(64) }
  let bad = 0
  for (const program of programs) {
    const { problems, functions: seen } = await checkProgram(program)
    if (!problems.length) { console.log(`${basename(program)}: ${seen} functions, none needs more than the common processor without asking first`); continue }
    bad += 1
    console.error(`${basename(program)}: ${problems.length} functions need a processor like the build computer's; the program ends there on others:`)
    for (const problem of problems.slice(0, Number(process.env.SHOW ?? 20))) console.error(`  ${problem}`)
  }
  if (bad) { console.error('Root fix: build the library without its "native" setting (see .cargo/config.toml), or let it ask the processor first.'); process.exit(1) }
}
