#!/usr/bin/env node
// Live-drill record: every live drill calls this at its end. A PR lands only with a record on its exact head
// (chariox/live-drill status, landing check, reviewer rule).
// node scripts/drills/live-drill-record.mjs --pr <repo#n> --head <sha> --cell <name> --verdict PASS|FAIL|BLOCKED
//   --evidence <file or dir> --kernel <kernel binary path | pid of the running kernel> [--started <ISO time>]
// The kernel must report the head through `chariox-kernel --source-commit`; otherwise the record is refused.
// Records are written once (mode 444) under $CHARIOX_LIVE_DRILLS_DIR (default /root/.chariox/dev/live-drills)
// as <repo>/<pr>/<head>/<cell>.json; a cell that already has a record on this head is refused.
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { chmodSync, linkSync, mkdirSync, readdirSync, readFileSync, realpathSync, statSync, unlinkSync, writeFileSync } from "node:fs"
import { join, relative, resolve } from "node:path"
import { pathToFileURL } from "node:url"

const VERDICTS = new Set(["PASS", "FAIL", "BLOCKED"])

export function parseArgs(argv) {
  const flags = new Map()
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i]?.startsWith("--") || argv[i + 1] === undefined) throw new Error(`expected --flag value pairs, got ${argv[i]}`)
    flags.set(argv[i].slice(2), argv[i + 1])
  }
  const need = name => {
    const value = flags.get(name)
    if (!value) throw new Error(`--${name} is required`)
    return value
  }
  const pr = /^(?:[\w.-]+\/)?([\w.-]+)#([1-9]\d*)$/.exec(need("pr"))
  if (!pr) throw new Error("--pr must look like chariox#1904 or charioxai/chariox#1904")
  const head = need("head")
  if (!/^[0-9a-f]{40}$/.test(head)) throw new Error("--head must be the full 40-character commit")
  const cell = need("cell")
  if (!/^[\w.-]{1,80}$/.test(cell)) throw new Error("--cell may hold letters, digits, '.', '_' and '-' only")
  const verdict = need("verdict")
  if (!VERDICTS.has(verdict)) throw new Error("--verdict must be PASS, FAIL or BLOCKED")
  const started = flags.get("started") ?? null
  if (started !== null && Number.isNaN(Date.parse(started))) throw new Error("--started must be an ISO time")
  return { repo: pr[1], pr: Number(pr[2]), head, cell, verdict, evidence: need("evidence"), kernel: need("kernel"), started }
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

export function kernelBinary(kernel) {
  return /^\d+$/.test(kernel) ? realpathSync(`/proc/${kernel}/exe`) : realpathSync(kernel)
}

export function record(options, { root = process.env.CHARIOX_LIVE_DRILLS_DIR || "/root/.chariox/dev/live-drills", now = () => new Date() } = {}) {
  const binary = kernelBinary(options.kernel)
  let sourceCommit
  try {
    sourceCommit = execFileSync(binary, ["--source-commit"], { encoding: "utf8", timeout: 30_000 }).trim()
  } catch {
    throw new Error(`kernel ${binary} has no recorded source commit; build it through the farm (CHARIOX_SOURCE_COMMIT) from ${options.head}`)
  }
  if (sourceCommit !== options.head) {
    throw new Error(`kernel ${binary} was built from ${sourceCommit}, not from the PR head ${options.head}; rebuild it from the head and run the drill again`)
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
    kernel: { path: binary, sha256: sha256(readFileSync(binary)), source_commit: sourceCommit },
    started: options.started,
    finished: now().toISOString(),
    evidence: { path: realpathSync(options.evidence), sha256: evidenceDigest(options.evidence) },
  }
  mkdirSync(dir, { recursive: true })
  const temporary = `${target}.${process.pid}.tmp`
  writeFileSync(temporary, `${JSON.stringify(body, null, 2)}\n`, { mode: 0o444 })
  chmodSync(temporary, 0o444)
  try {
    linkSync(temporary, target)
  } catch (error) {
    if (error.code === "EEXIST") throw new Error(`${target} already exists: a cell records once per head; push a new head or ask the coordinator for an override`)
    throw error
  } finally {
    unlinkSync(temporary)
  }
  return { path: target, body }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const { path, body } = record(parseArgs(process.argv.slice(2)))
    console.log(`live-drill record ${body.verdict} ${body.repo}#${body.pr} ${body.head} ${body.cell}: ${path}`)
  } catch (error) {
    console.error(`live-drill-record: ${error.message}`)
    process.exit(2)
  }
}
