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
// which prints a secret run token (stored only as a SHA-256 digest in kernel-attestation.json); it then records without
// --kernel and with --run <run token>. The attestation binds that one run and store: a directory that already holds an
// attestation is refused (each run attests into its own directory), the run token, store, head and cell must match, no
// evidence may predate the attested kernel process, attestations expire after 2 h, and the attestation commits only once
// the record is published (an interrupted publish does not burn the attestation).
// Either way the kernel must report the head through `chariox-kernel --source-commit`, run from /proc/<pid>/exe on Linux
// or the inode-verified lsof txt binary on macOS.
// Records are written once (mode 444) under $CHARIOX_LIVE_DRILLS_DIR (default /root/.chariox/dev/live-drills, or
// ~/.chariox/dev/live-drills on macOS)
// as <repo>/<pr>/<head>/<cell>.json; a cell that already has a record on this head is refused.
import { execFileSync } from "node:child_process"
import { createHash, randomBytes, randomUUID, timingSafeEqual } from "node:crypto"
import { chmodSync, existsSync, linkSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, statSync, unlinkSync, writeFileSync } from "node:fs"
import { homedir } from "node:os"
import { dirname, join, relative, resolve } from "node:path"
import { pathToFileURL } from "node:url"

const VERDICTS = new Set(["PASS", "FAIL", "BLOCKED"])
export const ATTESTATION = "kernel-attestation.json"
// A used attestation is claimed in the records store (<root>/.attestations/<run id>), outside the hashed evidence.
const CLAIMS = ".attestations"
// A harness writes its first logs shortly before it starts the kernel.
const HARNESS_LEAD_MS = 5 * 60_000
// Abandoned attestations from crashed runs expire after 2 hours.
export const ATTESTATION_MAX_AGE_MS = 2 * 60 * 60_000

// Linux drills run as root (a confined agent overrides HOME), so the store is /root/...; macOS has no /root and a sealed
// system volume, so its store lives under the user's home. CHARIOX_LIVE_DRILLS_DIR overrides both.
export function liveDrillsRoot({ platform = process.platform, env = process.env, home = homedir() } = {}) {
  if (env.CHARIOX_LIVE_DRILLS_DIR) return env.CHARIOX_LIVE_DRILLS_DIR
  return platform === "darwin" ? join(home, ".chariox/dev/live-drills") : "/root/.chariox/dev/live-drills"
}

const defaultRoot = () => liveDrillsRoot()

// Fail before a drill starts (attest) or before a record is built, not after a long run, when the store cannot take records.
function ensureRecordsRoot(root) {
  try {
    mkdirSync(root, { recursive: true })
  } catch (error) {
    throw new Error(`cannot write the live-drill records root ${root} (${error.code ?? error.message}): set CHARIOX_LIVE_DRILLS_DIR to a writable directory`)
  }
}

function canonicalPath(target) {
  const abs = resolve(target)
  const suffix = []
  let cur = abs
  while (!existsSync(cur)) {
    const parent = dirname(cur)
    if (parent === cur) return abs
    suffix.unshift(relative(parent, cur))
    cur = parent
  }
  return suffix.length ? join(realpathSync(cur), ...suffix) : realpathSync(cur)
}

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

function digestMatches(candidate, expectedHex) {
  if (typeof candidate !== "string" || typeof expectedHex !== "string" || !/^[0-9a-f]{64}$/.test(expectedHex)) return false
  const actual = Buffer.from(sha256(candidate), "hex")
  const expected = Buffer.from(expectedHex, "hex")
  return actual.length === expected.length && timingSafeEqual(actual, expected)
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

// On macOS (no /proc), resolve the main executable vnode via lsof (first txt entry) and the start time via ps -o lstart=,
// then verify that the file on disk still matches the running process's inode and predates its start.
export function darwinExe(pid, { exec = execFileSync, stat = statSync } = {}) {
  let lsofOut
  let psOut
  try {
    lsofOut = exec("lsof", ["-a", "-p", String(pid), "-d", "txt", "-F", "fDin"], { encoding: "utf8", timeout: 10_000 })
    psOut = exec("ps", ["-p", String(pid), "-o", "lstart="], {
      encoding: "utf8",
      timeout: 10_000,
      env: { ...process.env, LC_ALL: "C", TZ: "UTC" },
    })
  } catch {
    throw new Error(`cannot inspect macOS process ${pid}`)
  }
  let sawTxt = false
  let inTxt = false
  let ino = null
  let exePath = null
  for (const line of String(lsofOut ?? "").split(/\r?\n/)) {
    if (!line) continue
    const tag = line[0]
    const val = line.slice(1)
    if (tag === "f") {
      if (sawTxt) break
      inTxt = val === "txt"
      if (inTxt) sawTxt = true
      ino = null
    } else if (inTxt && tag === "i" && /^\d+$/.test(val)) {
      ino = Number(val)
    } else if (inTxt && tag === "n" && val.startsWith("/") && !val.endsWith(" (deleted)")) {
      exePath = val
      break
    }
  }
  const startedMs = Date.parse(`${String(psOut ?? "").trim()} UTC`)
  if (!exePath || !Number.isInteger(ino) || !Number.isFinite(startedMs)) {
    throw new Error(`cannot inspect macOS process ${pid}`)
  }
  const disk = stat(exePath)
  if (!disk?.isFile?.()) throw new Error(`binary ${exePath} for process ${pid} is not a regular file`)
  if (Number(disk.ino) !== ino) {
    throw new Error(`binary ${exePath} for process ${pid} was replaced on disk (inode mismatch: running ${ino}, on disk ${disk.ino})`)
  }
  if (disk.mtimeMs > startedMs + 1000) {
    throw new Error(`binary ${exePath} for process ${pid} was modified after the process started`)
  }
  return { link: exePath, exe: exePath, started_ms: startedMs }
}

const defaultExeOf = () => (process.platform === "darwin" ? darwinExe : procExe)

export function inspectKernel(pid, { exeOf = defaultExeOf() } = {}) {
  let found
  try {
    found = exeOf(pid)
  } catch (error) {
    if (/replaced on disk|modified after|not a regular file/.test(error?.message ?? "")) throw error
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

function pidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    return error?.code === "EPERM"
  }
}

function commitClaim(claimPath, target) {
  try {
    writeFileSync(claimPath, `${target}\n`, { mode: 0o444, flag: "wx" })
  } catch (error) {
    if (error.code !== "EEXIST") throw error
  }
}

// Publishes a file complete or not at all and never replaces an existing one: write a private copy, then link it into place.
function createExclusive(target, text, mode) {
  const temporary = `${target}.${process.pid}.${randomUUID()}.tmp`
  writeFileSync(temporary, text, { mode })
  try {
    linkSync(temporary, target)
  } finally {
    unlinkSync(temporary)
  }
}

function readLock(lockPath) {
  let text
  try {
    text = readFileSync(lockPath, "utf8")
  } catch (error) {
    if (error.code === "ENOENT") return null
    throw error
  }
  try {
    return { text, owner: JSON.parse(text) }
  } catch {
    throw new Error(`claim lock ${lockPath} is unreadable: remove it if no recorder is running`)
  }
}

// Clears a lock whose recorder died. Only the holder of the .reap guard may remove a lock, and it removes it only after reading
// it again unchanged, so a lock another recorder took in the meantime is never removed by path. Returns false when the lock
// changed and the caller has to look at it again.
function clearDeadLock(lockPath, dead, claimPath, runId, { isAlive, alreadyRecorded }) {
  const guard = `${lockPath}.reap`
  try {
    createExclusive(guard, `${process.pid}\n`, 0o600)
  } catch (error) {
    if (error.code === "EEXIST") throw new Error(`another recorder is clearing the stale lock ${lockPath}: retry, or remove ${guard} if no recorder is running`)
    throw error
  }
  try {
    const current = readLock(lockPath)
    if (!current || current.text !== dead.text || isAlive(current.owner?.pid)) return false
    // A previous recorder crashed mid-publish: commit the claim only if THIS run published its target.
    const target = dead.owner?.target
    if (target && existsSync(target)) {
      let publishedByRun = false
      try {
        publishedByRun = JSON.parse(readFileSync(target, "utf8")).attestation_run_id === runId
      } catch {
        publishedByRun = false
      }
      if (publishedByRun) {
        commitClaim(claimPath, target)
        unlinkSync(lockPath)
        throw alreadyRecorded()
      }
    }
    unlinkSync(lockPath)
    return true
  } finally {
    unlinkSync(guard)
  }
}

export function acquireClaimLock(claimsDir, runId, target, attestation, { isAlive = pidAlive } = {}) {
  mkdirSync(claimsDir, { recursive: true })
  const claimPath = join(claimsDir, runId)
  const lockPath = join(claimsDir, `${runId}.lock`)
  const alreadyRecorded = () => new Error(`${attestation} already recorded a run: attest the next run into a new directory`)

  if (existsSync(claimPath)) throw alreadyRecorded()

  for (let attempt = 0; attempt < 3; attempt += 1) {
    try {
      createExclusive(lockPath, `${JSON.stringify({ pid: process.pid, target, run_id: runId })}\n`, 0o600)
      return { claimPath, lockPath }
    } catch (error) {
      if (error.code !== "EEXIST") throw error
    }
    const existing = readLock(lockPath)
    if (!existing) continue
    if (existing.owner?.pid && isAlive(existing.owner.pid)) {
      throw new Error(`${attestation} is already being recorded by process ${existing.owner.pid}`)
    }
    clearDeadLock(lockPath, existing, claimPath, runId, { isAlive, alreadyRecorded })
  }
  throw new Error(`${attestation} is already being recorded`)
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

export function attest({ kernel, evidence, head, cell }, { root = defaultRoot(), exeOf, now = () => new Date() } = {}) {
  ensureRecordsRoot(root)
  mkdirSync(evidence, { recursive: true })
  const target = join(evidence, ATTESTATION)
  if (existsSync(target)) throw new Error(`${target} already exists: each drill run attests into its own new evidence directory`)
  const runToken = randomBytes(24).toString("hex")
  const body = {
    type: "kernel-attestation",
    run_id: randomUUID(),
    run_token_sha256: sha256(runToken),
    store: canonicalPath(root),
    head,
    cell,
    attested_at: now().toISOString(),
    kernel: inspectKernel(kernel, { exeOf }),
  }
  const stale = staleEvidence(evidence, body.kernel)
  if (stale) throw new Error(`${stale} predates the attested kernel process: each drill run attests into its own new evidence directory`)
  try {
    writeOnce(target, body)
  } catch (error) {
    if (error.code === "EEXIST") throw new Error(`${target} already exists: each drill run attests into its own new evidence directory`)
    throw error
  }
  return { path: target, body, runToken }
}

function drilledKernel(options, { exeOf, root, now, maxAgeMs }) {
  if (options.kernel !== null) return { kernel: inspectKernel(options.kernel, { exeOf }), attestation: null, runId: null }
  const attestation = join(options.evidence, ATTESTATION)
  if (!existsSync(attestation)) throw new Error(`pass --kernel <pid> while the drill's kernel runs, or attest it at drill start into ${attestation}`)
  const saved = JSON.parse(readFileSync(attestation, "utf8"))
  if (saved.type !== "kernel-attestation" || !saved.kernel?.source_commit || !saved.run_id || !saved.run_token_sha256 || !saved.store || !saved.attested_at) {
    throw new Error(`${attestation} is not a kernel attestation`)
  }
  if (!digestMatches(options.run, saved.run_token_sha256)) {
    throw new Error(`${attestation} belongs to another run: pass --run with the run token its attest step printed, or attest this run into a new directory`)
  }
  const expectedStore = canonicalPath(root)
  if (saved.store !== expectedStore) {
    throw new Error(`${attestation} is bound to store ${saved.store}, not ${expectedStore}`)
  }
  if (saved.head !== options.head || saved.cell !== options.cell) {
    throw new Error(`${attestation} attests ${saved.cell} on ${saved.head}, not ${options.cell} on ${options.head}`)
  }
  const attestedMs = Date.parse(saved.attested_at)
  const ageMs = now().getTime() - attestedMs
  if (!Number.isFinite(attestedMs) || ageMs < -60_000 || ageMs > maxAgeMs) {
    throw new Error(`${attestation} expired (${Math.round(ageMs / 60_000)} min old, max ${Math.round(maxAgeMs / 60_000)} min): run a fresh drill and attest it again`)
  }
  const stale = staleEvidence(options.evidence, saved.kernel)
  if (stale) throw new Error(`${stale} predates the attested kernel process: the evidence must come from the attested run`)
  return { kernel: saved.kernel, attestation, runId: saved.run_id }
}

export function record(
  options,
  {
    root = defaultRoot(),
    now = () => new Date(),
    exeOf,
    maxAgeMs = ATTESTATION_MAX_AGE_MS,
    writeRecord = writeOnce,
  } = {},
) {
  const { kernel, attestation, runId } = drilledKernel(options, { exeOf, root, now, maxAgeMs })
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
    ...(runId ? { attestation_run_id: runId } : {}),
  }
  ensureRecordsRoot(root)
  mkdirSync(dir, { recursive: true })

  if (!attestation) {
    try {
      writeRecord(target, body)
    } catch (error) {
      if (error.code === "EEXIST") throw new Error(`${target} already exists: a cell records once per head; push a new head or ask the coordinator for an override`)
      throw error
    }
    return { path: target, body }
  }

  // Two-phase crash-safe publish: hold a PID-checked lock, publish target, then commit the permanent claim.
  // A crash before writeRecord leaves a reclaimable dead-PID lock; a crash after writeRecord commits the claim on recovery.
  const { claimPath, lockPath } = acquireClaimLock(join(root, CLAIMS), runId, target, attestation)
  try {
    if (existsSync(claimPath)) {
      throw new Error(`${attestation} already recorded a run: attest the next run into a new directory`)
    }
    try {
      writeRecord(target, body)
    } catch (error) {
      if (error.code === "EEXIST") throw new Error(`${target} already exists: a cell records once per head; push a new head or ask the coordinator for an override`)
      throw error
    }
    commitClaim(claimPath, target)
  } finally {
    try { unlinkSync(lockPath) } catch { /* already gone */ }
  }
  return { path: target, body }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    if (process.argv[2] === "attest") {
      const { path, body, runToken } = attest(parseAttestArgs(process.argv.slice(3)))
      console.log(`live-drill attestation run ${runToken}: kernel pid ${body.kernel.pid} built from ${body.kernel.source_commit}: ${path}`)
    } else {
      const { path, body } = record(parseArgs(process.argv.slice(2)))
      console.log(`live-drill record ${body.verdict} ${body.repo}#${body.pr} ${body.head} ${body.cell}: ${path}`)
    }
  } catch (error) {
    console.error(`live-drill-record: ${error.message}`)
    process.exit(2)
  }
}
