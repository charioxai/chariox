import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

const workflow = await readFile(new URL("../.github/workflows/ci.yml", import.meta.url), "utf8")

test("CI exposes exactly one manual dispatch trigger", () => {
  const declarations = workflow.match(/^  workflow_dispatch:\s*$/gm) ?? []
  assert.equal(declarations.length, 1)
})

test("MP-01/MP-03 Rust CI installs Bubblewrap before isolation tests", () => {
  const rustJob = workflow.slice(workflow.indexOf("  rust:"))
  const install = rustJob.indexOf("sudo apt-get install -y bubblewrap")
  const firstTest = rustJob.indexOf("cargo test")
  assert.ok(install >= 0, "the runner must explicitly provide the product launcher")
  assert.ok(install < firstTest, "the launcher must be installed before Rust tests")
})


test("MP-08/MP-10 optimized kernel regression isolates App fixtures in a library dependency", async () => {
  const start = workflow.indexOf("      - name: Release session project assignment regression")
  assert.ok(start >= 0)
  const end = workflow.indexOf("      - name:", start + 1)
  const step = workflow.slice(start, end < 0 ? undefined : end)
  assert.ok(step.includes("python3 scripts/ci/release-session-project.py"))
  const [runner, harness] = await Promise.all([
    readFile(new URL("ci/release-session-project.py", import.meta.url), "utf8"),
    readFile(new URL("../packages/kernel-release-tests/Cargo.toml", import.meta.url), "utf8"),
  ])
  assert.ok(runner.includes("profile.release.package.chariox-kernel.codegen-units=256"))
  assert.ok(runner.includes('"--release"'))
  assert.ok(runner.includes('"chariox-kernel-release-tests", "--lib", "--no-run"'))
  assert.match(harness, /\[dependencies\][\s\S]*chariox-kernel = \{ path = "\.\.\/\.\.\/apps\/kernel" \}/)
  assert.ok(!harness.includes("test-fixtures"), "the harness consumes only the production library dependency")
  assert.ok(!runner.includes("chariox-app-runtime.debug-assertions"), "no dev-only App override is needed")
  assert.ok(!runner.includes("chariox-kernel.debug-assertions"))
  assert.ok(!runner.includes("opt-level="))
})

function assertNonTestKernelBinaryGate(source) {
  const rustJob = source.slice(source.indexOf("  rust:"))
  const start = rustJob.indexOf("      - name: Check non-test kernel binaries\n")
  assert.ok(start >= 0, "CI rust job must include a Check non-test kernel binaries step")
  const end = rustJob.indexOf("\n      - name:", start + 1)
  const step = rustJob.slice(start, end < 0 ? undefined : end)
  assert.match(step, /^        if: matrix\.suite == 'workspace' && matrix\.part == 'checks'$/m)
  assert.doesNotMatch(step, /^\s*continue-on-error:/m, "non-test kernel binary gate cannot ignore failures")
  const runLine = step.match(/^        run: (.+)$/m)?.[1]?.trim()
  assert.ok(runLine, "non-test kernel binary gate must have an active run command")
  assert.doesNotMatch(runLine, /\|\||set \+e|;\s*true\b/, "non-test kernel binary gate must not mask failures")
  assert.equal(
    runLine,
    "cargo check --locked --release -p chariox-kernel --bin chariox-kernel --bin chariox-cli",
    "non-test kernel binary gate must check production kernel and CLI binaries in release profile without cfg(test)",
  )
}

test("CI checks production kernel binaries without cfg(test) or debug_assertions", () => {
  assertNonTestKernelBinaryGate(workflow)
})

test("removing, weakening, or masking the non-test kernel binary gate is detected", () => {
  const stepLine = "      - name: Check non-test kernel binaries\n"
  const runLine = "        run: cargo check --locked --release -p chariox-kernel --bin chariox-kernel --bin chariox-cli"
  for (const [label, target, replacement] of [
    ["removed step", stepLine, "      - name: Skipped\n"],
    ["dropped --release", runLine, runLine.replace(" --release", "")],
    ["dropped chariox-kernel bin", runLine, runLine.replace(" --bin chariox-kernel", "")],
    ["masked failure", runLine, `${runLine} || true`],
    ["turned into cargo test", runLine, runLine.replace("cargo check", "cargo test")],
  ]) {
    const mutated = workflow.replace(target, replacement)
    assert.notEqual(mutated, workflow, `mutation ${label} must change workflow`)
    assert.throws(() => assertNonTestKernelBinaryGate(mutated), label)
  }
})

test("row 2177: the newest Node.js release reaches the kernel's compiler tests through sudo", async t => {
  const start = workflow.indexOf("      - name: Test the workflow compiler with the newest Node.js release\n")
  assert.ok(start >= 0)
  const script = workflow
    .slice(start, workflow.indexOf("\n        env:\n", start))
    .split("        run: |\n")[1]
    .split("\n")
    .map(line => line.slice(10))
    .join("\n")
  const root = await mkdtemp(join(tmpdir(), "newest-node-"))
  t.after(() => rm(root, { recursive: true, force: true }))
  const bins = join(root, "kernel-lib-bins")
  const tools = join(root, "tools")
  const program = async (path, text) => writeFile(path, `#!/bin/bash\n${text}\n`, { mode: 0o755 })
  await Promise.all([mkdir(bins), mkdir(tools), mkdir(join(root, "apps/kernel/base"), { recursive: true }), mkdir(join(root, "scripts/ci"), { recursive: true })])
  await Promise.all([
    copyFile(new URL("ci/delegated.sh", import.meta.url), join(root, "scripts/ci/delegated.sh")),
    writeFile(join(bins, "manifest.json"), JSON.stringify({ test_binary: "kernel-tests", base_test_binary: "kernel-base-tests" })),
    program(join(bins, "kernel-tests"), 'echo "upper=$1 node=$NODE"'),
    program(join(bins, "kernel-base-tests"), 'echo "base=$1 node=$NODE"'),
    program(join(tools, "node"), "echo v99.0.0"),
    // sudo and systemd-run hand on only what they are told to, as the real ones do.
    program(join(tools, "sudo"), `exec env -i PATH="${tools}:/usr/bin:/bin" "$@"`),
    program(join(tools, "systemd-run"), 'keep=(); while [ "$1" != -- ]; do case "$1" in --setenv=*) keep+=("${1#--setenv=}");; esac; shift; done; shift; exec env -i "${keep[@]}" "$@"'),
  ])
  const run = spawnSync("bash", ["-e", "-o", "pipefail", "-c", script], {
    cwd: root,
    encoding: "utf8",
    env: { PATH: `${tools}:/usr/bin:/bin`, HOME: root, RUNNER_TEMP: root },
  })
  assert.equal(run.status, 0, run.stderr)
  assert.equal(run.stdout, `v99.0.0\nbase=workflow_code node=${join(tools, "node")}\nupper=workflow_code node=${join(tools, "node")}\n`)
})
