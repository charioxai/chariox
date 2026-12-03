import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, unlinkSync, utimesSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import test from "node:test"

import { ATTESTATION, attest, evidenceDigest, parseArgs, parseAttestArgs, procStartMs, record } from "./live-drill-record.mjs"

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
  const { body: attested } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf })
  assert.equal(statSync(join(r.evidence, ATTESTATION)).mode & 0o777, 0o444)
  const { path, body } = record(parseArgs(args(r, ["--run", attested.run_id])), { root: r.store })
  assert.equal(body.kernel.pid, PID)
  assert.equal(body.kernel.source_commit, HEAD)
  // Recording leaves the evidence as hashed: the record's digest still matches it afterwards.
  assert.equal(evidenceDigest(r.evidence), body.evidence.sha256)
  unlinkSync(path)
  assert.throws(() => record(parseArgs(args(r, ["--run", attested.run_id])), { root: r.store }), /already recorded a run/)
})

test("a publish that fails gives the attestation back, so the same run can record once it is fixed", t => {
  const r = rig(t, HEAD)
  const { body: attested } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf })
  const blocked = join(r.store, "chariox", "1904", HEAD, "ft01.json")
  mkdirSync(join(r.store, "chariox", "1904", HEAD), { recursive: true })
  writeFileSync(blocked, "{}")
  assert.throws(() => record(parseArgs(args(r, ["--run", attested.run_id])), { root: r.store }), /already exists: a cell records once per head/)
  unlinkSync(blocked)
  assert.equal(record(parseArgs(args(r, ["--run", attested.run_id])), { root: r.store }).body.verdict, "PASS")
})

test("the start time comes from the kernel's own process record", { skip: process.platform !== "linux" }, () => {
  const started = Date.now() - process.uptime() * 1000
  assert.ok(Math.abs(procStartMs(process.pid) - started) < 5000, "procStartMs matches this process's start")
})

test("reusing an evidence directory for a later run with another kernel is refused", t => {
  const r = rig(t, HEAD)
  const { body: first } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf })
  const older = rig(t, OTHER)
  assert.throws(() => attest(parseAttestArgs(attestArgs(r)), { exeOf: older.exeOf }), /already exists: each drill run attests into its own new evidence directory/)
  // The later run skips attest and rewrites the verdicts: without the first run's id it cannot use that attestation.
  writeFileSync(join(r.evidence, "verdict.json"), '{"passed":true,"run":2}\n')
  assert.throws(() => record(parseArgs(args(r, [])), { root: r.store }), /belongs to another run/)
  assert.throws(() => record(parseArgs(args(r, ["--run", "someone-else"])), { root: r.store }), /belongs to another run/)
  assert.ok(first.run_id)
})

test("an attestation records only its own head and cell", t => {
  const r = rig(t, HEAD)
  const { body } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf })
  const other = ["--pr", "charioxai/chariox#1904", "--head", HEAD, "--cell", "ui", "--verdict", "PASS", "--evidence", r.evidence, "--run", body.run_id]
  assert.throws(() => record(parseArgs(other), { root: r.store }), /attests ft01 on a{40}, not ui on a{40}/)
})

test("evidence older than the attested kernel process is refused", t => {
  const r = rig(t, HEAD)
  const old = new Date(Date.now() - 3600_000)
  utimesSync(join(r.evidence, "verdict.json"), old, old)
  assert.throws(() => attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf }), /predates the attested kernel process/)
  const fresh = rig(t, HEAD)
  const { body } = attest(parseAttestArgs(attestArgs(fresh)), { exeOf: fresh.exeOf })
  utimesSync(join(fresh.evidence, "verdict.json"), old, old)
  assert.throws(() => record(parseArgs(args(fresh, ["--run", body.run_id])), { root: fresh.store }), /predates the attested kernel process/)
})

test("recording without a pid or an attestation is refused", t => {
  const r = rig(t, HEAD)
  assert.throws(() => record(parseArgs(args(r, [])), { root: r.store }), /pass --kernel <pid> while the drill's kernel runs, or attest it/)
})

test("an attestation of a kernel from another commit does not record for the head", t => {
  const r = rig(t, OTHER)
  const { body } = attest(parseAttestArgs(attestArgs(r)), { exeOf: r.exeOf })
  assert.throws(() => record(parseArgs(args(r, ["--run", body.run_id])), { root: r.store }), /built from b{40}, not from the PR head/)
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
