import assert from "node:assert/strict"
import { spawn, spawnSync } from "node:child_process"
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, symlinkSync, unlinkSync, utimesSync, writeFileSync } from "node:fs"
import { homedir, tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import test from "node:test"

import * as recorder from "./live-drill-record.mjs"
const { ATTESTATION, attest, evidenceDigest, parseArgs, parseAttestArgs, procStartMs, record } = recorder

const HEAD = "a".repeat(40)
const OTHER = "b".repeat(40)
const PID = 4242
const script = fileURLToPath(new URL("./live-drill-record.mjs", import.meta.url))

// A drilled kernel process: exeOf(pid) resolves like /proc/<pid>/exe would.
function rig(t, commit, { started = Date.now() } = {}) {
  const root = mkdtempSync(join(tmpdir(), "live-drill-record-"))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const kernel = join(root, "chariox-kernel")
  const answer = commit === null ? "echo 'unknown argument --source-commit' >&2; exit 2" : `echo ${commit}`
  writeFileSync(kernel, `#!/bin/sh\n[ "$1" = --source-commit ] || exit 2\n${answer}\n`, { mode: 0o755 })
  const evidence = join(root, "evidence")
  mkdirSync(evidence)
  writeFileSync(join(evidence, "verdict.json"), '{"passed":true}\n')
  const exeOf = pid => {
    if (pid !== PID) throw new Error("ENOENT")
    return { link: kernel, exe: kernel, started_ms: started }
  }
  return { root, kernel, evidence, exeOf, store: join(root, "records") }
}

const args = (r, extra = ["--kernel", String(PID)]) => ["--pr", "charioxai/chariox#1904", "--head", HEAD, "--cell", "ft01", "--verdict", "PASS",
  "--evidence", r.evidence, ...extra]

test("a file path is refused: only the drilled kernel's pid proves which binary ran", t => {
  const r = rig(t, HEAD)
  assert.throws(() => parseArgs(args(r, ["--kernel", r.kernel])), /--kernel must be the pid of the running drill kernel/)
  const cli = spawnSync(process.execPath, [script, ...args(r, ["--kernel", r.kernel])], { env: { ...process.env, CHARIOX_LIVE_DRILLS_DIR: r.store }, encoding: "utf8" })
  assert.equal(cli.status, 2)
  assert.throws(() => statSync(r.store))
})

test("a kernel process built from another commit is refused and nothing is written", t => {
  const r = rig(t, OTHER)
  assert.throws(() => record(parseArgs(args(r)), { root: r.store, exeOf: r.exeOf }), /built from b{40}, not from the PR head a{40}/)
  assert.throws(() => statSync(r.store))
})

test("a kernel without a recorded source commit is refused", t => {
  const r = rig(t, null)
  assert.throws(() => record(parseArgs(args(r)), { root: r.store, exeOf: r.exeOf }), /no recorded source commit/)
})

test("a pid that no longer runs is refused with the next step", t => {
  const r = rig(t, HEAD)
  assert.throws(() => record(parseArgs(args(r, ["--kernel", "9"])), { root: r.store, exeOf: r.exeOf }), /no running process 9: pass the pid .* or attest it at drill start/)
})

test("the running kernel built from the head writes one read-only record with both digests", t => {
  const r = rig(t, HEAD)
  const { path, body } = record(parseArgs(args(r, ["--kernel", String(PID), "--started", "2026-12-03T06:00:00Z"])),
    { root: r.store, exeOf: r.exeOf, now: () => new Date("2026-12-03T06:05:00Z") })
  assert.equal(path, join(r.store, "chariox", "1904", HEAD, "ft01.json"))
  assert.equal(statSync(path).mode & 0o777, 0o444)
  const saved = JSON.parse(readFileSync(path, "utf8"))
  assert.deepEqual(saved, body)
  assert.equal(saved.kernel.pid, PID)
  assert.equal(saved.kernel.source_commit, HEAD)
  assert.match(saved.kernel.sha256, /^[0-9a-f]{64}$/)
  assert.equal(saved.evidence.sha256, evidenceDigest(r.evidence))
  assert.equal(saved.finished, "2026-12-03T06:05:00.000Z")
})

const attestArgs = r => ["--kernel", String(PID), "--evidence", r.evidence, "--head", HEAD, "--cell", "ft01"]

test("a drill that stops its kernel attests it at start and records once from that run's attestation", t => {
  const r = rig(t, HEAD)
  const { runToken } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  assert.equal(statSync(join(r.evidence, ATTESTATION)).mode & 0o777, 0o444)
  const { path, body } = record(parseArgs(args(r, ["--run", runToken])), { root: r.store })
  assert.equal(body.kernel.pid, PID)
  assert.equal(body.kernel.source_commit, HEAD)
  // Recording leaves the evidence as hashed: the record's digest still matches it afterwards.
  assert.equal(evidenceDigest(r.evidence), body.evidence.sha256)
  unlinkSync(path)
  assert.throws(() => record(parseArgs(args(r, ["--run", runToken])), { root: r.store }), /already recorded a run/)
})

test("a publish that fails gives the attestation back, so the same run can record once it is fixed", t => {
  const r = rig(t, HEAD)
  const { runToken } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  const blocked = join(r.store, "chariox", "1904", HEAD, "ft01.json")
  mkdirSync(join(r.store, "chariox", "1904", HEAD), { recursive: true })
  writeFileSync(blocked, "{}")
  assert.throws(() => record(parseArgs(args(r, ["--run", runToken])), { root: r.store }), /already exists: a cell records once per head/)
  unlinkSync(blocked)
  assert.equal(record(parseArgs(args(r, ["--run", runToken])), { root: r.store }).body.verdict, "PASS")
})

test("the start time comes from the kernel's own process record", { skip: process.platform !== "linux" }, () => {
  const started = Date.now() - process.uptime() * 1000
  assert.ok(Math.abs(procStartMs(process.pid) - started) < 5000, "procStartMs matches this process's start")
})

test("reusing an evidence directory for a later run with another kernel is refused", t => {
  const r = rig(t, HEAD)
  const { body: first } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  const older = rig(t, OTHER)
  assert.throws(() => attest(parseAttestArgs(attestArgs(r)), { exeOf: older.exeOf, root: r.store }), /already exists: each drill run attests into its own new evidence directory/)
  // The later run skips attest and rewrites the verdicts: without the first run's token it cannot use that attestation.
  writeFileSync(join(r.evidence, "verdict.json"), '{"passed":true,"run":2}\n')
  assert.throws(() => record(parseArgs(args(r, [])), { root: r.store }), /belongs to another run/)
  assert.throws(() => record(parseArgs(args(r, ["--run", "someone-else"])), { root: r.store }), /belongs to another run/)
  assert.ok(first.run_id)
})

test("an attestation records only its own head and cell", t => {
  const r = rig(t, HEAD)
  const { runToken } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  const other = ["--pr", "charioxai/chariox#1904", "--head", HEAD, "--cell", "ui", "--verdict", "PASS", "--evidence", r.evidence, "--run", runToken]
  assert.throws(() => record(parseArgs(other), { root: r.store }), /attests ft01 on a{40}, not ui on a{40}/)
})

test("evidence older than the attested kernel process is refused", t => {
  const r = rig(t, HEAD)
  const old = new Date(Date.now() - 3600_000)
  utimesSync(join(r.evidence, "verdict.json"), old, old)
  assert.throws(() => attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store }), /predates the attested kernel process/)
  const fresh = rig(t, HEAD)
  const { runToken } = attest(parseAttestArgs(attestArgs(fresh)), { exeOf: fresh.exeOf, root: fresh.store })
  utimesSync(join(fresh.evidence, "verdict.json"), old, old)
  assert.throws(() => record(parseArgs(args(fresh, ["--run", runToken])), { root: fresh.store }), /predates the attested kernel process/)
})

test("recording without a pid or an attestation is refused", t => {
  const r = rig(t, HEAD)
  assert.throws(() => record(parseArgs(args(r, [])), { root: r.store }), /pass --kernel <pid> while the drill's kernel runs, or attest it/)
})

test("an attestation of a kernel from another commit does not record for the head", t => {
  const r = rig(t, OTHER)
  const { runToken } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  assert.throws(() => record(parseArgs(args(r, ["--run", runToken])), { root: r.store }), /built from b{40}, not from the PR head/)
})

test("a cell records once per head", t => {
  const r = rig(t, HEAD)
  record(parseArgs(args(r)), { root: r.store, exeOf: r.exeOf })
  assert.throws(() => record(parseArgs(args(r)), { root: r.store, exeOf: r.exeOf }), /already exists: a cell records once per head/)
})

test("arguments are checked before anything runs", () => {
  assert.throws(() => parseArgs(["--pr", "chariox"]), /--pr must look like/)
  assert.throws(() => parseArgs(["--pr", "..#1"]), /--pr must look like/)
  assert.throws(() => parseArgs(["--pr", "chariox#1", "--head", "abc"]), /full 40-character commit/)
  assert.throws(() => parseArgs(["--pr", "chariox#1", "--head", HEAD, "--cell", "..", "--verdict", "PASS", "--evidence", "e"]), /--cell may hold/)
  assert.throws(() => parseArgs(["--pr", "chariox#1", "--head", HEAD, "--cell", "x", "--verdict", "OK"]), /PASS, FAIL or BLOCKED/)
})

test("R891-C1: an interrupted publish before target exists does not consume the attestation", t => {
  const r = rig(t, HEAD)
  const res = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  const token = res.runToken ?? res.body.run_id
  // Simulate a process killed after taking the publish lock/claim but before publishing the record.
  const claimsDir = join(r.store, ".attestations")
  mkdirSync(claimsDir, { recursive: true })
  const target = join(r.store, "chariox", "1904", HEAD, "ft01.json")
  writeFileSync(join(claimsDir, `${res.body.run_id}.lock`), JSON.stringify({ pid: 999999999, target }) + "\n")
  // Also verify: injecting a simulated crash right after lock acquisition via publish hook leaves no committed claim.
  assert.throws(() => record(parseArgs(args(r, ["--run", token])), {
    root: r.store,
    writeRecord: () => { throw new Error("simulated crash before publish") },
  }), /simulated crash before publish/)
  // Retry succeeds and publishes once.
  const published = record(parseArgs(args(r, ["--run", token])), { root: r.store })
  assert.equal(published.body.verdict, "PASS")
  assert.equal(published.path, target)
})

test("R891-C1b: a crash after target publish commits the claim so deleting target cannot replay", t => {
  const r = rig(t, HEAD)
  const res = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  const token = res.runToken ?? res.body.run_id
  const target = join(r.store, "chariox", "1904", HEAD, "ft01.json")
  mkdirSync(join(r.store, "chariox", "1904", HEAD), { recursive: true })
  writeFileSync(target, JSON.stringify({ type: "drill", attestation_run_id: res.body.run_id }) + "\n", { mode: 0o444 })
  mkdirSync(join(r.store, ".attestations"), { recursive: true })
  writeFileSync(join(r.store, ".attestations", `${res.body.run_id}.lock`), JSON.stringify({ pid: 999999999, target }) + "\n")
  assert.throws(() => record(parseArgs(args(r, ["--run", token])), { root: r.store }), /already recorded a run/)
  unlinkSync(target)
  assert.throws(() => record(parseArgs(args(r, ["--run", token])), { root: r.store }), /already recorded a run/)
})

test("R891-C1d: a dead lock when target belongs to another run does not burn this attestation", t => {
  const r = rig(t, HEAD)
  const res = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  const target = join(r.store, "chariox", "1904", HEAD, "ft01.json")
  mkdirSync(join(r.store, "chariox", "1904", HEAD), { recursive: true })
  writeFileSync(target, JSON.stringify({ type: "drill", attestation_run_id: "other-run" }) + "\n", { mode: 0o444 })
  mkdirSync(join(r.store, ".attestations"), { recursive: true })
  writeFileSync(join(r.store, ".attestations", `${res.body.run_id}.lock`), JSON.stringify({ pid: 999999999, target }) + "\n")
  assert.throws(() => record(parseArgs(args(r, ["--run", res.runToken])), { root: r.store }), /already exists: a cell records once per head/)
  unlinkSync(target)
  assert.equal(record(parseArgs(args(r, ["--run", res.runToken])), { root: r.store }).body.verdict, "PASS")
})

test("R891-C1c: a concurrent live publish lock refuses a second recorder", t => {
  const r = rig(t, HEAD)
  const res = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  const token = res.runToken ?? res.body.run_id
  const target = join(r.store, "chariox", "1904", HEAD, "ft01.json")
  mkdirSync(join(r.store, ".attestations"), { recursive: true })
  writeFileSync(join(r.store, ".attestations", `${res.body.run_id}.lock`), JSON.stringify({ pid: process.pid, target }) + "\n")
  assert.throws(() => record(parseArgs(args(r, ["--run", token])), { root: r.store }), /already being recorded/)
})

test("R891-C2: one attestation is bound to one store and cannot record into a second store", t => {
  const r = rig(t, HEAD)
  const otherStore = join(r.root, "second-store")
  const res = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store })
  const token = res.runToken ?? res.body.run_id
  assert.throws(() => record(parseArgs(args(r, ["--run", token])), { root: otherStore }), /bound to store/)
  // Symlink pointing to the same canonical store still works.
  mkdirSync(r.store, { recursive: true })
  const storeLink = join(r.root, "records-link")
  symlinkSync(r.store, storeLink)
  const published = record(parseArgs(args(r, ["--run", token])), { root: storeLink })
  assert.equal(published.body.verdict, "PASS")
  // Still refused in the second store afterwards.
  assert.throws(() => record(parseArgs(args(r, ["--run", token])), { root: otherStore }), /bound to store/)
})

test("R891-C3: a crashed run leaves no reusable run token on disk and attestations expire", t => {
  const r = rig(t, HEAD)
  const t0 = new Date("2026-12-04T10:00:00Z")
  const res = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: r.store, now: () => t0 })
  assert.ok(typeof res.runToken === "string" && res.runToken.length >= 32, "attest must return a secret runToken")
  const onDiskRaw = readFileSync(join(r.evidence, ATTESTATION), "utf8")
  assert.ok(!onDiskRaw.includes(res.runToken), "kernel-attestation.json must not contain the secret runToken")
  const onDisk = JSON.parse(onDiskRaw)
  // Passing run_id or run_token_sha256 copied from disk is refused.
  assert.throws(() => record(parseArgs(args(r, ["--run", onDisk.run_id])), { root: r.store, now: () => new Date("2026-12-04T10:05:00Z") }), /belongs to another run/)
  if (onDisk.run_token_sha256) {
    assert.throws(() => record(parseArgs(args(r, ["--run", onDisk.run_token_sha256])), { root: r.store, now: () => new Date("2026-12-04T10:05:00Z") }), /belongs to another run/)
  }
  // Even with the real runToken, an expired attestation (> 2h old) is refused.
  assert.throws(() => record(parseArgs(args(r, ["--run", res.runToken])), { root: r.store, now: () => new Date("2026-12-04T13:00:00Z") }), /expired/)
  // Within the window, the real runToken succeeds.
  const ok = record(parseArgs(args(r, ["--run", res.runToken])), { root: r.store, now: () => new Date("2026-12-04T10:30:00Z") })
  assert.equal(ok.body.verdict, "PASS")
})

test("R891-C4: macOS darwinExe resolves running binary via lsof inode + ps lstart and refuses replaced binaries", t => {
  assert.equal(typeof recorder.darwinExe, "function", "darwinExe must be exported")
  const r = rig(t, HEAD)
  const st = statSync(r.kernel)
  const lstart = new Date(Math.ceil(st.mtimeMs / 1000) * 1000 + 5000).toUTCString().replace(" GMT", "")
  const mockExec = (cmd, argv) => {
    if (cmd === "lsof") {
      return `p${PID}\nftxt\nD0x1000004\ni${st.ino}\nn${r.kernel}\nftxt\nD0x1000004\ni999999\nn/usr/lib/dyld\n`
    }
    if (cmd === "ps") {
      assert.ok(argv.includes("lstart="))
      return `Thu Dec  4 10:00:00 2026\n`
    }
    throw new Error(`unexpected cmd ${cmd}`)
  }
  const fixedStartMs = Date.parse("Thu Dec  4 10:00:00 2026 UTC")
  const validStat = () => ({ isFile: () => true, ino: st.ino, mtimeMs: fixedStartMs - 10_000 })
  const found = recorder.darwinExe(PID, { exec: mockExec, stat: validStat })
  assert.equal(found.exe, r.kernel)
  assert.equal(found.link, r.kernel)
  assert.equal(found.started_ms, fixedStartMs)

  // Replaced binary on disk (different inode) is refused!
  const replacedStat = () => ({ isFile: () => true, ino: st.ino + 1, mtimeMs: fixedStartMs - 10_000 })
  assert.throws(() => recorder.darwinExe(PID, { exec: mockExec, stat: replacedStat }), /replaced on disk|inode/)

  // Binary modified after process started is refused!
  const newerStat = () => ({ isFile: () => true, ino: st.ino, mtimeMs: fixedStartMs + 5000 })
  assert.throws(() => recorder.darwinExe(PID, { exec: mockExec, stat: newerStat }), /modified after/)

  // Missing process is refused!
  const deadExec = () => ""
  assert.throws(() => recorder.darwinExe(PID, { exec: deadExec, stat: validStat }), /cannot inspect/)

  // Deleted main executable must NOT fall through to a subsequent dylib txt entry!
  const deletedMainExec = (cmd) => {
    if (cmd === "lsof") return `p${PID}\nftxt\nD0x1000004\ni${st.ino}\nn${r.kernel} (deleted)\nftxt\nD0x1000004\ni999999\nn/usr/lib/dyld\n`
    if (cmd === "ps") return `Thu Dec  4 10:00:00 2026\n`
    throw new Error(`unexpected cmd ${cmd}`)
  }
  assert.throws(() => recorder.darwinExe(PID, { exec: deletedMainExec, stat: validStat }), /cannot inspect/)
  assert.ok(lstart)
})

test("R891-D1: the default records root works on macOS and an unwritable root is refused before the drill runs", t => {
  assert.equal(recorder.liveDrillsRoot({ platform: "darwin", env: {}, home: "/Users/dev" }), "/Users/dev/.chariox/dev/live-drills")
  assert.equal(recorder.liveDrillsRoot({ platform: "linux", env: {}, home: "/home/dev" }), "/root/.chariox/dev/live-drills")
  assert.equal(recorder.liveDrillsRoot({ platform: "darwin", env: { CHARIOX_LIVE_DRILLS_DIR: "/data/drills" }, home: "/Users/dev" }), "/data/drills")

  const r = rig(t, HEAD)
  const blocker = join(r.root, "not-a-directory")
  writeFileSync(blocker, "x")
  const unwritable = join(blocker, "live-drills")
  assert.throws(() => attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf, root: unwritable }), /cannot write the live-drill records root .*CHARIOX_LIVE_DRILLS_DIR/)
  assert.equal(existsSync(join(r.evidence, ATTESTATION)), false, "no attestation is bound to a store that cannot take the record")
  assert.throws(() => record(parseArgs(args(r)), { root: unwritable, exeOf: r.exeOf }), /cannot write the live-drill records root .*CHARIOX_LIVE_DRILLS_DIR/)
  assert.ok(homedir())
})

test("R891-L1: a claim lock is never visible half-written", { timeout: 60_000 }, async t => {
  const r = rig(t, HEAD)
  const claims = join(r.root, "claims")
  mkdirSync(claims)
  const lockPath = join(claims, "run-1.lock")
  const target = join(r.root, "x".repeat(2000), "ft01.json")
  const reader = spawn(process.execPath, ["-e", `
    const { readFileSync } = require("node:fs")
    let bad = 0, seen = 0
    const stop = Date.now() + 5000
    while (Date.now() < stop) {
      let text
      try { text = readFileSync(${JSON.stringify(lockPath)}, "utf8") } catch { continue }
      seen += 1
      try { JSON.parse(text) } catch { bad += 1 }
      if (seen % 1000 === 0 && require("node:fs").existsSync(${JSON.stringify(join(claims, "stop"))})) break
    }
    console.log(JSON.stringify({ bad, seen }))
  `], { stdio: ["ignore", "pipe", "inherit"] })
  let out = ""
  reader.stdout.on("data", chunk => { out += chunk })
  const done = new Promise(resolve => reader.on("close", resolve))
  const deadline = Date.now() + 3000
  let rounds = 0
  while (Date.now() < deadline) {
    const lock = recorder.acquireClaimLock(claims, "run-1", target, "att")
    unlinkSync(lock.lockPath)
    rounds += 1
    if (rounds % 200 === 0) await new Promise(resolve => setImmediate(resolve))
  }
  writeFileSync(join(claims, "stop"), "")
  await done
  const { bad, seen } = JSON.parse(out)
  assert.ok(seen > 0, "the reader saw the lock at least once")
  assert.equal(bad, 0, `${bad} of ${seen} reads saw a partly written lock`)
})

test("R891-L2: clearing a dead lock never removes a lock another recorder took in between", t => {
  const r = rig(t, HEAD)
  const claims = join(r.root, "claims")
  mkdirSync(claims)
  const lockPath = join(claims, "run-1.lock")
  const target = join(r.root, "ft01.json")
  const live = { pid: process.pid, target, run_id: "run-1" }
  writeFileSync(lockPath, JSON.stringify({ pid: 999999999, target, run_id: "run-1" }) + "\n")
  // Another recorder clears the same dead lock and takes it just as this one decides the owner is dead.
  let raced = false
  const isAlive = pid => {
    if (pid === 999999999 && !raced) {
      raced = true
      unlinkSync(lockPath)
      writeFileSync(lockPath, JSON.stringify(live) + "\n")
    }
    return pid === process.pid
  }
  assert.throws(() => recorder.acquireClaimLock(claims, "run-1", target, "att", { isAlive }), /already being recorded by process/)
  assert.deepEqual(JSON.parse(readFileSync(lockPath, "utf8")), live, "the live recorder's lock is untouched")
})

test("R891-L3: a dead lock is cleared once and the next recorder takes it", t => {
  const r = rig(t, HEAD)
  const claims = join(r.root, "claims")
  mkdirSync(claims)
  const target = join(r.root, "ft01.json")
  writeFileSync(join(claims, "run-1.lock"), JSON.stringify({ pid: 999999999, target, run_id: "run-1" }) + "\n")
  const lock = recorder.acquireClaimLock(claims, "run-1", target, "att")
  assert.equal(JSON.parse(readFileSync(lock.lockPath, "utf8")).pid, process.pid)
  assert.equal(existsSync(`${lock.lockPath}.reap`), false, "the clearing guard is released")
})
