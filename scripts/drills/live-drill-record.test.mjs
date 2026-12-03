import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import test from "node:test"

import { evidenceDigest, parseArgs, record } from "./live-drill-record.mjs"

const HEAD = "a".repeat(40)
const OTHER = "b".repeat(40)
const script = fileURLToPath(new URL("./live-drill-record.mjs", import.meta.url))

function rig(t, commit) {
  const root = mkdtempSync(join(tmpdir(), "live-drill-record-"))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const kernel = join(root, "chariox-kernel")
  const answer = commit === null ? "echo 'no recorded source commit' >&2; exit 1" : `echo ${commit}`
  writeFileSync(kernel, `#!/bin/sh\n[ "$1" = --source-commit ] || exit 2\n${answer}\n`, { mode: 0o755 })
  const evidence = join(root, "evidence")
  mkdirSync(evidence)
  writeFileSync(join(evidence, "verdict.json"), '{"passed":true}\n')
  return { root, kernel, evidence, store: join(root, "records") }
}

const args = (r, extra = []) => ["--pr", "charioxai/chariox#1904", "--head", HEAD, "--cell", "ft01", "--verdict", "PASS",
  "--evidence", r.evidence, "--kernel", r.kernel, ...extra]

test("a kernel built from another commit is refused and nothing is written", t => {
  const r = rig(t, OTHER)
  assert.throws(() => record(parseArgs(args(r)), { root: r.store }), /built from b{40}, not from the PR head a{40}/)
  const cli = spawnSync(process.execPath, [script, ...args(r)], { env: { ...process.env, CHARIOX_LIVE_DRILLS_DIR: r.store }, encoding: "utf8" })
  assert.equal(cli.status, 2)
  assert.throws(() => statSync(r.store))
})

test("a kernel without a recorded source commit is refused", t => {
  const r = rig(t, null)
  assert.throws(() => record(parseArgs(args(r)), { root: r.store }), /no recorded source commit/)
})

test("a kernel built from the head writes one read-only record with both digests", t => {
  const r = rig(t, HEAD)
  const { path, body } = record(parseArgs(args(r, ["--started", "2026-12-03T06:00:00Z"])), { root: r.store, now: () => new Date("2026-12-03T06:05:00Z") })
  assert.equal(path, join(r.store, "chariox", "1904", HEAD, "ft01.json"))
  assert.equal(statSync(path).mode & 0o777, 0o444)
  const saved = JSON.parse(readFileSync(path, "utf8"))
  assert.deepEqual(saved, body)
  assert.equal(saved.verdict, "PASS")
  assert.equal(saved.kernel.source_commit, HEAD)
  assert.match(saved.kernel.sha256, /^[0-9a-f]{64}$/)
  assert.equal(saved.evidence.sha256, evidenceDigest(r.evidence))
  assert.equal(saved.finished, "2026-12-03T06:05:00.000Z")
})

test("a cell records once per head", t => {
  const r = rig(t, HEAD)
  record(parseArgs(args(r)), { root: r.store })
  assert.throws(() => record(parseArgs(args(r)), { root: r.store }), /already exists: a cell records once per head/)
})

test("arguments are checked before anything runs", () => {
  assert.throws(() => parseArgs(["--pr", "chariox"]), /--pr must look like/)
  assert.throws(() => parseArgs(["--pr", "chariox#1", "--head", "abc"]), /full 40-character commit/)
  assert.throws(() => parseArgs(["--pr", "chariox#1", "--head", HEAD, "--cell", "x", "--verdict", "OK"]), /PASS, FAIL or BLOCKED/)
})
