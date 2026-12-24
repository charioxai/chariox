#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Looks at finished programs: do they run on every computer of their architecture, or only on ones like the build computer?
//   node scripts/check-program-processor.mjs PROGRAM...
// A program built for one processor ends with "invalid opcode" elsewhere, and no test on the build computer shows it (tracker 1136).
// So every function with instructions above the common level (x86-64: nothing from AVX on; arm64: no dot products, matrix or
// scalable-vector instructions) must be one that runs only after the processor was asked: a speech_<variant>__ function
// (apps/kernel/speech), whose own level is checked too, or one of the libraries in ASKS_FIRST.
// The terminal program and Setup are Bun with our code in it, and Bun has no function names. They are started on an emulated common
// processor instead (qemu-user); that shows the start, and that the Bun for new processors was not taken.
import { execFile, spawn } from 'node:child_process'
import { availableParallelism } from 'node:os'
import { basename } from 'node:path'
import { createInterface } from 'node:readline'
import { pathToFileURL } from 'node:url'
import { promisify } from 'node:util'

const run = promisify(execFile)
const objdump = process.env.OBJDUMP ?? 'objdump'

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

/**
 * The same for arm64. The common level is ARMv8.0 on Linux (Raspberry Pi 4) and the M1 on macOS. Order matters.
 * Unlike x86, code for a newer processor can hide in ordinary atomics, so each extension of the build computer counts.
 */
export function armLevel(name, operands, apple) {
  name = name.replace(/\.\d+[a-z]$/, '') // macOS writes the arrangement behind the name: bfcvtn.4h
  if (/\bza\d*\b|\bzt0\b/.test(operands) || /^(smstart|smstop|rdsvl)$/.test(name)) return 'sme'
  if (/\bz\d+(\.[bhsdq])?\b|\bp\d+(\/[mz]|\.[bhsd])/.test(operands) || /^(ptrue|whilel|rdvl|cnt[bhwd]$|inc[bhwd]$|dec[bhwd]$)/.test(name)) return 'sve'
  if (/^(smmla|ummla|usmmla|usdot|sudot)$/.test(name)) return 'i8mm'
  if (/^(bfdot|bfmmla|bfmlal[bt]?|bfcvtn?2?)$/.test(name)) return 'bf16'
  if (/^(cpy[fpme]|set[pme]n?t?$|setg[pme])/.test(name)) return 'mops'
  if (apple) return null
  if (/^(sdot|udot)$/.test(name)) return 'dotprod'
  if (/^(casp?|swp|(ld|st)(add|clr|eor|set|[su]max|[su]min))(a|l|al)?[bh]?$/.test(name)) return 'lse'
  if (/^(aes|sha1|sha256|sha512|sm3|sm4|eor3|rax1|xar|bcax)/.test(name) || (/^pmull2?$/.test(name) && /\.1q/.test(operands))) return 'crypto'
  if (/^sqrdml[as]h$/.test(name)) return 'rdm'
  if (/^(fcmla|fcadd|fjcvtzs|frint(32|64)|fml[as]l2?$)/.test(name)) return 'armv8.3'
  if (/^(ldapu?r|stlur)(s?[bhw])?$/.test(name)) return 'rcpc'
  if (/^(retaa|retab|br?l?r?a[ab]z?|eretaa|eretab|ldra[ab]|(aut|pac)[id][ab]|(aut|pac)[id]z[ab]|pacga|xpac[id])$/.test(name) && !/^b(l|r)?$/.test(name)) return 'armv8.3'
  if (/^(cfinv|rmif|setf(8|16)|axflag|xaflag|irg|stz?2?g|ldg|wfet|wfit)$/.test(name)) return 'armv8.4'
  // Only the plain conversions to and from half precision are common.
  if (/^(f|[su]cvtf$)/.test(name) && !/^fcvt([ln]2?)?$/.test(name) && /\bv\d+\.[48]?h\b|\bh\d+\b/.test(operands)) return 'fp16'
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
  // libcrypto (rustls crypto backend): OPENSSL_cpuid_setup fills OPENSSL_ia32cap_P; every assembly dispatcher reads it. The names without prefix are its local labels.
  /^aws_lc_\d/,
  /^L(curve25519_x25519|edwards25519_|mld_|mlk_|p(256|384|521)_|sha3_keccak(4|2_f1600_loop$|_f1600_alt_loop$))/,
  // arm64: only gcm_ghash_v8 jumps there, which CRYPTO_ghash_init takes when gcm_pmull_capable().
  /^gcm_ghash_v8_4x$/,
  /^(_aesni_ctr32_(ghash_)?6x|__bn_(postx4x_internal|sqrx8x_reduction)|(__)?ecp_nistz256_(ord_)?((mul|sqr)_montx|avx2_select_w\d)|mulx4x_internal|chacha20_poly1305_(open|seal)_avx2|(skip_)?iv_len_12_init_IV)$/,
  // libcrypto on macOS: the note of its author stands behind this plain function, and four of its letters read like one SVE instruction.
  // Linux files mark such data, macOS files do not.
  /^_bn_mul4x_mont$/,
  // FFmpeg (libavcodec, libavutil): av_get_cpu_flags, then EXTERNAL_AVX(cpu_flags) and the like before each group of functions.
  /^ff_\w+_(avx|avx2|fma3|neon_dotprod|neon_i8mm|dotprod|i8mm|armv8)$/,
  // FFmpeg 7.1.6 (libavcodec/aarch64/me_cmp_init_aarch64.c:89,125-128): assigned only under have_dotprod(cpu_flags); both omit the ff_ prefix.
  /^(sse16|vsse_intra16)_neon_dotprod$/,
  // Its helper idct_dc_add_avx has no name of its own and stands behind this one; only ff_h264_idct_add16intra_10_avx calls it.
  /^ff_h264_idct_add16intra_10_sse2$/,
  // Atomics of GCC and Rust on ARM: __aarch64_have_lse_atomics is read in each of them.
  /^__aarch64_(cas|swp|ldadd|ldclr|ldeor|ldset)\d+_\w+$/,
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

/** `bun build --compile` puts our code into a section of its own. */
async function isBun(program) {
  const { stdout } = await run(objdump, ['-h', program], { maxBuffer: 2 ** 26 }).catch(() => ({ stdout: '' }))
  return /\s(\.bun|__bun|__BUN)\s/.test(stdout)
}

/** Starts a Bun program on an emulated common processor: SSE4.2 without AVX (2008), or the Raspberry Pi 4's. */
async function startsOnCommonProcessor(program, arch) {
  const [emulator, cpu] = arch === 'x86_64' ? ['qemu-x86_64', 'Nehalem'] : ['qemu-aarch64', 'cortex-a72']
  try {
    await run(emulator, ['-cpu', cpu, program, '--version'], { timeout: 60_000 })
    return []
  } catch (error) {
    if (error.code === 'ENOENT') return [`${emulator} is missing; install qemu-user`]
    return [`does not start on a common processor (${cpu}): ${error.signal ?? `exit ${error.code}`} ${String(error.stderr ?? '').trim().slice(-200)}`]
  }
}

/** Reads one stretch of the program and returns Map function -> Map level -> [count, first instruction]. */
function readStretch(program, arch, apple, from, to) {
  const wide = arch === 'x86_64'
    ? '^[0-9a-f]+ <|\t(\\{?v|tile|tdp|mulx|rorx|sarx|shlx|shrx|pdep|pext|andn|bextr|bzhi|bls)|%[yz]mm'
    : '^[0-9a-f]+ <|\t([su]dot|[su]mmla|us|sudot|sm|bf|rdvl|rdsvl|cnt[bhwd]|inc[bhwd]|dec[bhwd]|ptrue|whilel|cpy|set|cas|swp|ld(add|clr|eor|set|[su]m|ap|ra|g)|st(add|clr|eor|set|[su]m|lur|z?2?g)|aes|sha|sm[34]|eor3|rax1|xar|bcax|pmull|sqrdml|f(cmla|cadd|jcvt|rint|ml)|ret(aa|ab)|eret|bl?ra|aut|pac|xpac|cfinv|rmif|axflag|xaflag|irg|wf[ei]t)|[^a-z]z[0-9]+|p[0-9]+[/.]|za|\t(f|[su]cvtf).*(v[0-9]+\\.[48]?h|h[0-9])'
  const found = new Map()
  return new Promise((resolve, reject) => {
    const dump = spawn(objdump, ['-d', '--no-show-raw-insn', `--start-address=${from}`, ...(to ? [`--stop-address=${to}`] : []), program], { stdio: ['ignore', 'pipe', 'inherit'] })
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
  if (await isBun(program)) {
    // macOS has no such emulator, and Bun has one build for all of Apple's processors there.
    if (/Mach-O/.test(kind)) return { problems: [], started: 'is Bun, which has one build for every Mac of this kind' }
    return { problems: await startsOnCommonProcessor(program, arch), started: 'starts on an emulated common processor' }
  }
  const starts = await functions(program)
  // Without names nobody can say which function asks first.
  if (!starts.length) return { problems: ['has no function names; check it before it is stripped'], functions: 0 }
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
    const { problems, functions: seen, started } = await checkProgram(program)
    if (!problems.length && started) { console.log(`${basename(program)}: ${started}`); continue }
    if (!problems.length) { console.log(`${basename(program)}: ${seen} functions, none needs more than the common processor without asking first`); continue }
    bad += 1
    console.error(started ? `${basename(program)}:` : `${basename(program)}: ${problems.length} functions need a processor like the build computer's; the program ends there on others:`)
    for (const problem of problems.slice(0, Number(process.env.SHOW ?? 20))) console.error(`  ${problem}`)
  }
  if (bad) { console.error('Root fix: build it for the common processor (the speech library: .cargo/config.toml; Bun: the baseline target), or let it ask the processor first.'); process.exit(1) }
}
