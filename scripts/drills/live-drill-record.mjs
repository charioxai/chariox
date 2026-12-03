#!/usr/bin/env node
// Live-drill record: every live drill calls this at its end. A PR lands only with a record on its exact head
// (chariox/live-drill status, landing check, reviewer rule).
//
// The kernel is identified by the process the drill ran, never by a file path: a fresh binary built after the drill
// would otherwise pass for the head.
//   node scripts/drills/live-drill-record.mjs --pr <repo#n> --head <sha> --cell <name> --verdict PASS|FAIL|BLOCKED
//     --evidence <file or dir> --kernel <pid of the drilled kernel, still running> [--started <ISO time>]
// A drill whose harness stops its kernel before the end attests the running kernel at drill start, into its evidence directory:
//   node scripts/drills/live-drill-record.mjs attest --kernel <pid> --evidence <dir> --head <sha> --cell <name>
// which prints a run id; it then records without --kernel and with --run <run id>. The attestation binds that one run: a
// directory that already holds an attestation is refused (each run attests into its own directory), the run id, head and
// cell must match, no evidence may predate the attested kernel process, and the attestation records once.
// Either way the kernel must report the head through `chariox-kernel --source-commit`, run from /proc/<pid>/exe.
// Records are written once (mode 444) under $CHARIOX_LIVE_DRILLS_DIR (default /root/.chariox/dev/live-drills)
// as <repo>/<pr>/<head>/<cell>.json; a cell that already has a record on this head is refused.
import { execFileSync } from "node:child_process"
import { createHash, randomUUID } from "node:crypto"
import { chmodSync, existsSync, linkSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, statSync, unlinkSync, writeFileSync } from "node:fs"
import { join, relative, resolve } from "node:path"
import { pathToFileURL } from "node:url"

const VERDICTS = new Set(["PASS", "FAIL", "BLOCKED"])
export const ATTESTATION = "kernel-attestation.json"
// A used attestation is claimed in the records store (<root>/.attestations/<run id>), outside the hashed evidence.
const CLAIMS = ".attestations"
// A harness writes its first logs shortly before it starts the kernel.
const HARNESS_LEAD_MS = 5 * 60_000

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

function headOf(head) {
  if (!/^[0-9a-f]{40}$/.test(head ?? "")) throw new Error("--head must be the full 40-character commit")
  return head
}

function cellOf(cell) {
  if (!/^[\w.-]{1,80}$/.test(cell ?? "") || /^\.+$/.test(cell)) throw new Error("--cell may hold letters, digits, '.', '_' and '-' only")
  return cell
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
  const head = headOf(need("head"))
  const cell = cellOf(need("cell"))
  const verdict = need("verdict")
  if (!VERDICTS.has(verdict)) throw new Error("--verdict must be PASS, FAIL or BLOCKED")
  const started = flags.get("started") ?? null
  if (started !== null && Number.isNaN(Date.parse(started))) throw new Error("--started must be an ISO time")
  const kernel = flags.has("kernel") ? pidOf(flags.get("kernel")) : null
  const run = flags.get("run") ?? null
  return { repo: pr[1], pr: Number(pr[2]), head, cell, verdict, evidence: need("evidence"), kernel, run, started }
}

export function parseAttestArgs(argv) {
  const flags = flagsOf(argv)
  if (!flags.get("evidence")) throw new Error("--evidence <dir> is required")
  return { kernel: pidOf(flags.get("kernel")), evidence: flags.get("evidence"), head: headOf(flags.get("head")), cell: cellOf(flags.get("cell")) }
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
// When a process started: field 22 of /proc/<pid>/stat (clock ticks after boot) plus the boot time from /proc/stat.
// (The /proc/<pid> entry's own times are set when procfs first looks the entry up, not when the process started.)
export function procStartMs(pid) {
  const stat = readFileSync(`/proc/${pid}/stat`, "utf8")
  const ticks = Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[19])
  const boot = Number(/^btime (\d+)$/m.exec(readFileSync("/proc/stat", "utf8"))?.[1])
  const hz = Number(execFileSync("getconf", ["CLK_TCK"], { encoding: "utf8" }).trim())
  if (!Number.isFinite(ticks) || !Number.isFinite(boot) || !(hz > 0)) throw new Error(`cannot read the start time of process ${pid}`)
  return (boot + ticks / hz) * 1000
}

export const procExe = pid => ({ link: readlinkSync(`/proc/${pid}/exe`), exe: `/proc/${pid}/exe`, started_ms: procStartMs(pid) })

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
  return { pid, path: found.link, sha256: sha256(readFileSync(found.exe)), source_commit: sourceCommit, started_at: new Date(found.started_ms).toISOString() }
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

// Files a run leaves in its evidence directory, oldest modification first.
function evidenceFiles(dir) {
  const files = []
  const walk = d => {
    for (const entry of readdirSync(d, { withFileTypes: true })) {
      const full = join(d, entry.name)
      if (entry.isDirectory()) walk(full)
      else files.push(full)
    }
  }
  walk(dir)
  return files
}

// The first evidence file older than the attested kernel process allows, if any.
function staleEvidence(dir, kernel) {
  const since = Date.parse(kernel.started_at) - HARNESS_LEAD_MS
  return evidenceFiles(dir).find(file => statSync(file).mtimeMs < since)
}

export function attest({ kernel, evidence, head, cell }, { exeOf, now = () => new Date() } = {}) {
  mkdirSync(evidence, { recursive: true })
  const target = join(evidence, ATTESTATION)
  if (existsSync(target)) throw new Error(`${target} already exists: each drill run attests into its own new evidence directory`)
  const body = { type: "kernel-attestation", run_id: randomUUID(), head, cell, attested_at: now().toISOString(), kernel: inspectKernel(kernel, { exeOf }) }
  const stale = staleEvidence(evidence, body.kernel)
  if (stale) throw new Error(`${stale} predates the attested kernel process: each drill run attests into its own new evidence directory`)
  try {
    writeOnce(target, body)
  } catch (error) {
    if (error.code === "EEXIST") throw new Error(`${target} already exists: each drill run attests into its own new evidence directory`)
    throw error
  }
  return { path: target, body }
}

function drilledKernel(options, exeOf) {
  if (options.kernel !== null) return { kernel: inspectKernel(options.kernel, { exeOf }), attestation: null }
  const attestation = join(options.evidence, ATTESTATION)
  if (!existsSync(attestation)) throw new Error(`pass --kernel <pid> while the drill's kernel runs, or attest it at drill start into ${attestation}`)
  const saved = JSON.parse(readFileSync(attestation, "utf8"))
  if (saved.type !== "kernel-attestation" || !saved.kernel?.source_commit || !saved.run_id) throw new Error(`${attestation} is not a kernel attestation`)
  if (options.run !== saved.run_id) throw new Error(`${attestation} belongs to another run: pass --run with the run id its attest step printed, or attest this run into a new directory`)
  if (saved.head !== options.head || saved.cell !== options.cell) throw new Error(`${attestation} attests ${saved.cell} on ${saved.head}, not ${options.cell} on ${options.head}`)
  const stale = staleEvidence(options.evidence, saved.kernel)
  if (stale) throw new Error(`${stale} predates the attested kernel process: the evidence must come from the attested run`)
  return { kernel: saved.kernel, attestation }
}

export function record(options, { root = process.env.CHARIOX_LIVE_DRILLS_DIR || "/root/.chariox/dev/live-drills", now = () => new Date(), exeOf } = {}) {
  const { kernel, attestation } = drilledKernel(options, exeOf)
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
  // Claim the attestation before publishing and give the claim back if publishing fails, so the two never disagree.
  const claim = attestation && join(root, CLAIMS, JSON.parse(readFileSync(attestation, "utf8")).run_id)
  if (claim) {
    mkdirSync(join(root, CLAIMS), { recursive: true })
    try {
      writeFileSync(claim, `${target}\n`, { mode: 0o444, flag: "wx" })
    } catch (error) {
      if (error.code === "EEXIST") throw new Error(`${attestation} already recorded a run: attest the next run into a new directory`)
      throw error
    }
  }
  try {
    writeOnce(target, body)
  } catch (error) {
    if (claim) unlinkSync(claim)
    if (error.code === "EEXIST") throw new Error(`${target} already exists: a cell records once per head; push a new head or ask the coordinator for an override`)
    throw error
  }
  return { path: target, body }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    if (process.argv[2] === "attest") {
      const { path, body } = attest(parseAttestArgs(process.argv.slice(3)))
      console.log(`live-drill attestation run ${body.run_id}: kernel pid ${body.kernel.pid} built from ${body.kernel.source_commit}: ${path}`)
    } else {
      const { path, body } = record(parseArgs(process.argv.slice(2)))
      console.log(`live-drill record ${body.verdict} ${body.repo}#${body.pr} ${body.head} ${body.cell}: ${path}`)
    }
  } catch (error) {
    console.error(`live-drill-record: ${error.message}`)
    process.exit(2)
  }
}
