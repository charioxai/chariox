import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

const repoRoot = fileURLToPath(new URL("../", import.meta.url))
const scriptPath = join(repoRoot, "scripts", "check-kernel-nontest.sh")

function runWithStubCargo(t, args, { exitCode = 0 } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "check-kernel-nontest-"))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const logFile = join(dir, "cargo-args.json")
  const stub = join(dir, "cargo-stub")
  writeFileSync(
    stub,
    `#!/usr/bin/env node
const fs = require("node:fs");
fs.writeFileSync(process.env.STUB_CARGO_LOG, JSON.stringify(process.argv.slice(2)));
process.exit(Number(process.env.STUB_CARGO_EXIT || "0"));
`,
    { mode: 0o755 },
  )
  const result = spawnSync("bash", [scriptPath, ...args], {
    cwd: repoRoot,
    env: {
      ...process.env,
      CARGO_BIN: stub,
      STUB_CARGO_LOG: logFile,
      STUB_CARGO_EXIT: String(exitCode),
    },
    encoding: "utf8",
  })
  let recordedArgs = null
  try {
    recordedArgs = JSON.parse(readFileSync(logFile, "utf8"))
  } catch {}
  return { result, recordedArgs }
}

test("package.json exposes check:kernel-nontest pointing at scripts/check-kernel-nontest.sh", () => {
  const pkg = JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8"))
  assert.equal(pkg.scripts["check:kernel-nontest"], "scripts/check-kernel-nontest.sh")
})

test("default invocation checks production kernel and CLI binaries in release profile without cfg(test)", (t) => {
  const { result, recordedArgs } = runWithStubCargo(t, [])
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(recordedArgs, [
    "check",
    "--locked",
    "--release",
    "-p",
    "chariox-kernel",
    "--bin",
    "chariox-kernel",
    "--bin",
    "chariox-cli",
  ])
})

test("--debug omits --release while keeping non-test kernel binary check", (t) => {
  const { result, recordedArgs } = runWithStubCargo(t, ["--debug"])
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(recordedArgs, [
    "check",
    "--locked",
    "-p",
    "chariox-kernel",
    "--bin",
    "chariox-kernel",
    "--bin",
    "chariox-cli",
  ])
})

test("--target forwards cross-compilation triple for ARM64 release pre-flight", (t) => {
  const { result, recordedArgs } = runWithStubCargo(t, ["--target", "aarch64-unknown-linux-gnu"])
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(recordedArgs, [
    "check",
    "--locked",
    "--release",
    "--target",
    "aarch64-unknown-linux-gnu",
    "-p",
    "chariox-kernel",
    "--bin",
    "chariox-kernel",
    "--bin",
    "chariox-cli",
  ])
})

test("non-zero cargo check exit code propagates without masking", (t) => {
  const { result } = runWithStubCargo(t, [], { exitCode: 101 })
  assert.equal(result.status, 101)
})

test("unknown option or test flags are refused with exit 2", (t) => {
  for (const badArgs of [["--unknown"], ["--tests"], ["--target"]]) {
    const { result, recordedArgs } = runWithStubCargo(t, badArgs)
    assert.equal(result.status, 2, `expected exit 2 for ${badArgs.join(" ")}`)
    assert.equal(recordedArgs, null, `cargo must not execute for ${badArgs.join(" ")}`)
  }
})
