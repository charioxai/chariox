import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import test from "node:test"

import { ATTESTATION, attest, evidenceDigest, parseArgs, parseAttestArgs, record } from "./live-drill-record.mjs"

const HEAD = "a".repeat(40)
const OTHER = "b".repeat(40)
const PID = 4242
const script = fileURLToPath(new URL("./live-drill-record.mjs", import.meta.url))

// A drilled kernel process: exeOf(pid) resolves like /proc/<pid>/exe would.
function rig(t, commit) {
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
    return { link: kernel, exe: kernel }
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

test("a drill that stops its kernel attests it at start and records from the attestation", t => {
  const r = rig(t, HEAD)
  attest(parseAttestArgs(["--kernel", String(PID), "--evidence", r.evidence]), { exeOf: r.exeOf })
  assert.equal(statSync(join(r.evidence, ATTESTATION)).mode & 0o777, 0o444)
  assert.throws(() => attest({ kernel: PID, evidence: r.evidence }, { exeOf: r.exeOf }), /one drill attests one kernel/)
  const { body } = record(parseArgs(args(r, [])), { root: r.store })
  assert.equal(body.kernel.pid, PID)
  assert.equal(body.kernel.source_commit, HEAD)
})

test("recording without a pid or an attestation is refused", t => {
  const r = rig(t, HEAD)
  assert.throws(() => record(parseArgs(args(r, [])), { root: r.store }), /pass --kernel <pid> while the drill's kernel runs, or attest it/)
})

test("an attestation of a kernel from another commit does not record for the head", t => {
  const r = rig(t, OTHER)
  attest({ kernel: PID, evidence: r.evidence }, { exeOf: r.exeOf })
  assert.throws(() => record(parseArgs(args(r, [])), { root: r.store }), /built from b{40}, not from the PR head/)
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
