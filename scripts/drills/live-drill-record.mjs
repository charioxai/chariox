#!/usr/bin/env node
// Live-drill record: every live drill calls this at its end. A PR lands only with a record on its exact head
// (chariox/live-drill status, landing check, reviewer rule).
//
// The kernel is identified by the process the drill ran, never by a file path: a fresh binary built after the drill
// would otherwise pass for the head.
//   node scripts/drills/live-drill-record.mjs --pr <repo#n> --head <sha> --cell <name> --verdict PASS|FAIL|BLOCKED
//     --evidence <file or dir> --kernel <pid of the drilled kernel, still running> [--started <ISO time>]
// A drill whose harness stops its kernel before the end attests the running kernel first, into its evidence directory:
//   node scripts/drills/live-drill-record.mjs attest --kernel <pid> --evidence <dir>
// and then records without --kernel; the record takes the kernel from <dir>/kernel-attestation.json.
// Either way the kernel must report the head through `chariox-kernel --source-commit`, run from /proc/<pid>/exe.
// Records are written once (mode 444) under $CHARIOX_LIVE_DRILLS_DIR (default /root/.chariox/dev/live-drills)
// as <repo>/<pr>/<head>/<cell>.json; a cell that already has a record on this head is refused.
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { chmodSync, existsSync, linkSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, statSync, unlinkSync, writeFileSync } from "node:fs"
import { join, relative, resolve } from "node:path"
import { pathToFileURL } from "node:url"

const VERDICTS = new Set(["PASS", "FAIL", "BLOCKED"])
export const ATTESTATION = "kernel-attestation.json"

function flagsOf(argv) {
  const flags = new Map()
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i]?.startsWith("--") || argv[i + 1] === undefined) throw new Error(`expected --flag value pairs, got ${argv[i]}`)
    flags.set(argv[i].slice(2), argv[i + 1])
  }
  return flags
}

function pidOf(value) {
  if (!/^[1-9]\d*$/.test(value ?? "")) throw new Error("--kernel must be the pid of the running drill kernel (a file path cannot prove which binary the drill ran)")
  return Number(value)
}

export function parseArgs(argv) {
  const flags = flagsOf(argv)
  const need = name => {
    const value = flags.get(name)
    if (!value) throw new Error(`--${name} is required`)
    return value
  }
  const pr = /^(?:[\w.-]+\/)?([\w.-]+)#([1-9]\d*)$/.exec(need("pr"))
  if (!pr || /^\.+$/.test(pr[1])) throw new Error("--pr must look like chariox#1904 or charioxai/chariox#1904")
  const head = need("head")
  if (!/^[0-9a-f]{40}$/.test(head)) throw new Error("--head must be the full 40-character commit")
  const cell = need("cell")
  if (!/^[\w.-]{1,80}$/.test(cell) || /^\.+$/.test(cell)) throw new Error("--cell may hold letters, digits, '.', '_' and '-' only")
  const verdict = need("verdict")
  if (!VERDICTS.has(verdict)) throw new Error("--verdict must be PASS, FAIL or BLOCKED")
  const started = flags.get("started") ?? null
  if (started !== null && Number.isNaN(Date.parse(started))) throw new Error("--started must be an ISO time")
  const kernel = flags.has("kernel") ? pidOf(flags.get("kernel")) : null
  return { repo: pr[1], pr: Number(pr[2]), head, cell, verdict, evidence: need("evidence"), kernel, started }
}

export function parseAttestArgs(argv) {
  const flags = flagsOf(argv)
  if (!flags.get("evidence")) throw new Error("--evidence <dir> is required")
  return { kernel: pidOf(flags.get("kernel")), evidence: flags.get("evidence") }
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex")
}

// A directory's digest covers every file's relative path and content, in sorted order.
export function evidenceDigest(path) {
  if (!statSync(path).isDirectory()) return sha256(readFileSync(path))
  const files = []
  const walk = dir => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name)
      if (entry.isDirectory()) walk(full)
      else if (entry.isFile()) files.push(full)
    }
  }
  walk(path)
  const manifest = files.sort().map(file => `${sha256(readFileSync(file))}  ${relative(path, file)}`).join("\n")
  return sha256(manifest)
}

// The binary a running process executes: /proc/<pid>/exe, which still reads the original file after it was replaced on disk.
export const procExe = pid => ({ link: readlinkSync(`/proc/${pid}/exe`), exe: `/proc/${pid}/exe` })

export function inspectKernel(pid, { exeOf = procExe } = {}) {
  let found
  try {
    found = exeOf(pid)
  } catch {
    throw new Error(`no running process ${pid}: pass the pid of the drill's kernel while it still runs, or attest it at drill start`)
  }
  let sourceCommit
  try {
    sourceCommit = execFileSync(found.exe, ["--source-commit"], { encoding: "utf8", timeout: 30_000 }).trim()
  } catch {
    throw new Error(`kernel process ${pid} (${found.link}) has no recorded source commit; build it through the farm (CHARIOX_SOURCE_COMMIT) from the PR head`)
  }
  return { pid, path: found.link, sha256: sha256(readFileSync(found.exe)), source_commit: sourceCommit }
}

function writeOnce(target, body) {
  const temporary = `${target}.${process.pid}.tmp`
  writeFileSync(temporary, `${JSON.stringify(body, null, 2)}\n`, { mode: 0o444 })
  chmodSync(temporary, 0o444)
  try {
    linkSync(temporary, target)
  } finally {
    unlinkSync(temporary)
  }
}

export function attest({ kernel, evidence }, { exeOf, now = () => new Date() } = {}) {
  if (!statSync(evidence).isDirectory()) throw new Error("--evidence must be the drill's evidence directory")
  const target = join(evidence, ATTESTATION)
  const body = { type: "kernel-attestation", attested_at: now().toISOString(), kernel: inspectKernel(kernel, { exeOf }) }
  try {
    writeOnce(target, body)
  } catch (error) {
    if (error.code === "EEXIST") throw new Error(`${target} already exists: one drill attests one kernel`)
    throw error
  }
  return { path: target, body }
}

function drilledKernel(options, exeOf) {
  if (options.kernel !== null) return inspectKernel(options.kernel, { exeOf })
  const attestation = join(options.evidence, ATTESTATION)
  if (!existsSync(attestation)) throw new Error(`pass --kernel <pid> while the drill's kernel runs, or attest it at drill start into ${attestation}`)
  const saved = JSON.parse(readFileSync(attestation, "utf8"))
  if (saved.type !== "kernel-attestation" || !saved.kernel?.source_commit) throw new Error(`${attestation} is not a kernel attestation`)
  return saved.kernel
}

export function record(options, { root = process.env.CHARIOX_LIVE_DRILLS_DIR || "/root/.chariox/dev/live-drills", now = () => new Date(), exeOf } = {}) {
  const kernel = drilledKernel(options, exeOf)
  if (kernel.source_commit !== options.head) {
    throw new Error(`the drilled kernel (${kernel.path}) was built from ${kernel.source_commit}, not from the PR head ${options.head}; rebuild it from the head and run the drill again`)
  }
  const dir = join(root, options.repo, String(options.pr), options.head)
  const target = join(dir, `${options.cell}.json`)
  const body = {
    type: "drill",
    repo: options.repo,
    pr: options.pr,
    head: options.head,
    cell: options.cell,
    verdict: options.verdict,
    kernel,
    started: options.started,
    finished: now().toISOString(),
    evidence: { path: realpathSync(options.evidence), sha256: evidenceDigest(options.evidence) },
  }
  mkdirSync(dir, { recursive: true })
  try {
    writeOnce(target, body)
  } catch (error) {
    if (error.code === "EEXIST") throw new Error(`${target} already exists: a cell records once per head; push a new head or ask the coordinator for an override`)
    throw error
  }
  return { path: target, body }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    if (process.argv[2] === "attest") {
      const { path, body } = attest(parseAttestArgs(process.argv.slice(3)))
      console.log(`live-drill attestation: kernel pid ${body.kernel.pid} built from ${body.kernel.source_commit}: ${path}`)
    } else {
      const { path, body } = record(parseArgs(process.argv.slice(2)))
      console.log(`live-drill record ${body.verdict} ${body.repo}#${body.pr} ${body.head} ${body.cell}: ${path}`)
    }
  } catch (error) {
    console.error(`live-drill-record: ${error.message}`)
    process.exit(2)
  }
}
