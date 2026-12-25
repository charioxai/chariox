// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
  await Promise.all([
    mkdir(bins),
    mkdir(tools),
    mkdir(join(root, "apps/kernel/base"), { recursive: true }),
    mkdir(join(root, "apps/kernel/state"), { recursive: true }),
    mkdir(join(root, "scripts/ci"), { recursive: true }),
  ])
  await Promise.all([
    copyFile(new URL("ci/delegated.sh", import.meta.url), join(root, "scripts/ci/delegated.sh")),
    writeFile(
      join(bins, "manifest.json"),
      JSON.stringify({
        base_test_binary: "kernel-base-tests",
        state_test_binary: "kernel-state-tests",
        group_state_test_binary: "kernel-group-state-tests",
        group_runtime_test_binary: "kernel-group-runtime-tests",
        group_surface_test_binary: "kernel-group-surface-tests",
      }),
    ),
    program(join(bins, "kernel-base-tests"), 'echo "base=$1 node=$NODE"'),
    program(join(bins, "kernel-state-tests"), 'echo "state=$1 node=$NODE"'),
    program(join(bins, "kernel-group-state-tests"), 'echo "group-state=$1 node=$NODE"'),
    program(join(bins, "kernel-group-runtime-tests"), 'echo "group-runtime=$1 node=$NODE"'),
    program(join(bins, "kernel-group-surface-tests"), 'echo "group-surface=$1 node=$NODE"'),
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
  assert.equal(
    run.stdout,
    [
      "v99.0.0",
      `base=workflow_code node=${join(tools, "node")}`,
      `state=workflow_code node=${join(tools, "node")}`,
      `group-state=workflow_code node=${join(tools, "node")}`,
      `group-runtime=workflow_code node=${join(tools, "node")}`,
      `group-surface=workflow_code node=${join(tools, "node")}`,
      "",
    ].join("\n"),
  )
})

function yamlJobBlock(source, jobName) {
  const marker = `  ${jobName}:\n`
  const start = source.indexOf(marker)
  assert.ok(start >= 0, `CI workflow must declare job "${jobName}"`)
  const rest = source.slice(start + marker.length)
  const next = rest.search(/\n  [a-z][a-z0-9_-]*:\n/)
  return next < 0 ? source.slice(start) : source.slice(start, start + marker.length + next)
}

function parseKernelTestGroups(kernelCargoToml) {
  const start = kernelCargoToml.indexOf("[features]\n")
  assert.ok(start >= 0, "apps/kernel/Cargo.toml must declare [features]")
  const rest = kernelCargoToml.slice(start + "[features]\n".length)
  const nextSection = rest.search(/\n\[/)
  const features = nextSection >= 0 ? rest.slice(0, nextSection) : rest
  const groups = [...features.matchAll(/^\s*(test-group-[a-z0-9_-]+)\s*=/gm)].map(m => m[1])
  assert.ok(groups.length > 0, "apps/kernel/Cargo.toml must declare test-group-* features")
  return groups
}

function parseWorkspaceKernelPackages(rootCargoToml) {
  const members = rootCargoToml.match(/members\s*=\s*\[([\s\S]*?)\]/)?.[1] ?? ""
  return [...members.matchAll(/"(apps\/kernel(?:\/([^"]+))?)"/g)].map(m => ({
    dir: m[1],
    pkg: m[2] ? `chariox-kernel-${m[2]}` : "chariox-kernel",
  }))
}

function assertKernelSplitCiContract({ ciYml, runRustTestsPy, rootCargoToml, kernelCargoToml }) {
  const groups = parseKernelTestGroups(kernelCargoToml)
  const kernelPkgs = parseWorkspaceKernelPackages(rootCargoToml)
  assert.ok(
    kernelPkgs.some(entry => entry.pkg === "chariox-kernel-state"),
    "workspace Cargo.toml must include apps/kernel/state",
  )

  const buildJob = yamlJobBlock(ciYml, "rust-kernel-build")
  assert.match(
    buildJob,
    /^\s*CARGO_BUILD_PIPELINING:\s*['"]?false['"]?\s*$/m,
    "rust-kernel-build must disable Cargo pipelining to stay under 16 GB",
  )
  assert.ok(
    buildJob.includes('python3 scripts/ci/run-rust-tests.py kernel-build --out-dir "$RUNNER_TEMP/kernel-lib-bins"'),
    "rust-kernel-build must build prebuilt kernel test artifacts",
  )

  const kernelJob = yamlJobBlock(ciYml, "rust-kernel")
  const targets = [...kernelJob.matchAll(/^\s+target:\s*([a-z0-9_-]+)\s*$/gm)].map(m => m[1])
  assert.equal(
    new Set(targets).size,
    targets.length,
    `rust-kernel matrix must not duplicate targets: ${targets.join(", ")}`,
  )
  const expectedTargets = ["state", ...groups.map(group => `group-${group.slice("test-group-".length)}`)]
  for (const target of expectedTargets) {
    assert.ok(
      targets.includes(target),
      `rust-kernel matrix is missing target "${target}" (found: ${targets.join(", ")})`,
    )
  }
  assert.deepEqual(
    [...targets].sort(),
    [...expectedTargets].sort(),
    `rust-kernel matrix targets must match state + all test-group-* features exactly`,
  )
  assert.match(
    kernelJob,
    /scripts\/ci\/run-rust-tests\.py kernel[\s\S]*--target "\$TEST_TARGET"/,
    "rust-kernel must pass --target \"$TEST_TARGET\" to run-rust-tests.py kernel",
  )
  assert.match(
    kernelJob,
    /^\s*TEST_TARGET:\s*\$\{\{\s*matrix\.target\s*\}\}\s*$/m,
    "rust-kernel must wire TEST_TARGET from matrix.target",
  )

  const newestNodeStart = kernelJob.indexOf("      - name: Test the workflow compiler with the newest Node.js release\n")
  assert.ok(newestNodeStart >= 0, "rust-kernel must keep the newest Node.js workflow compiler step")
  const newestNodeStep = kernelJob.slice(newestNodeStart)
  for (const key of [
    "base_test_binary",
    "state_test_binary",
    ...groups.map(group => `group_${group.slice("test-group-".length).replace(/-/g, "_")}_test_binary`),
  ]) {
    assert.ok(
      newestNodeStep.includes(key),
      `newest Node.js workflow_code step must run ${key}`,
    )
  }

  const rustJob = yamlJobBlock(ciYml, "rust")
  assert.match(
    rustJob,
    /^\s*CARGO_BUILD_PIPELINING:\s*['"]?false['"]?\s*$/m,
    "rust job must disable Cargo pipelining to avoid base+state overlap",
  )
  assert.ok(
    rustJob.includes("cargo test --locked -p chariox-kernel --no-default-features --features test-group-surface client_protocol_conformance"),
    "Client protocol conformance gate must compile only test-group-surface",
  )
  const offLinuxStart = rustJob.indexOf("      - name: Kernel library with the off-Linux device module\n")
  assert.ok(offLinuxStart >= 0, "rust job must keep the off-Linux device module check")
  const offLinuxEnd = rustJob.indexOf("\n      - name:", offLinuxStart + 1)
  const offLinuxStep = rustJob.slice(offLinuxStart, offLinuxEnd < 0 ? undefined : offLinuxEnd)
  for (const pkg of ["chariox-kernel-base", "chariox-kernel-device", "chariox-kernel-state", "chariox-kernel"]) {
    assert.ok(
      offLinuxStep.includes(`-p ${pkg}`),
      `off-Linux device check must include -p ${pkg}`,
    )
  }

  const wsMatch = rustJob.match(/--workspace-command\s+([^\n]+)/)
  assert.ok(wsMatch, "rust job must declare --workspace-command")
  const excluded = [...wsMatch[1].matchAll(/--exclude\s+([a-z0-9_-]+)/g)].map(m => m[1])
  assert.ok(
    excluded.includes("chariox-kernel"),
    "workspace command must exclude chariox-kernel so lib tests do not run twice",
  )
  assert.ok(
    excluded.includes("chariox-kernel-state"),
    "workspace command must exclude chariox-kernel-state so state lib tests do not run twice",
  )
  const dedicatedPkgs = new Set(["chariox-kernel", "chariox-kernel-state"])
  for (const pkg of excluded) {
    assert.ok(
      dedicatedPkgs.has(pkg),
      `workspace command excludes ${pkg} without a dedicated rust-kernel leg`,
    )
  }
  for (const entry of kernelPkgs) {
    const inWorkspace = !excluded.includes(entry.pkg)
    const inDedicated = dedicatedPkgs.has(entry.pkg)
    assert.notEqual(
      inWorkspace,
      inDedicated,
      `kernel crate ${entry.pkg} must run in exactly one place (inWorkspace=${inWorkspace}, inDedicated=${inDedicated})`,
    )
  }

  assert.ok(
    runRustTestsPy.includes("CARGO_BUILD_PIPELINING"),
    "run-rust-tests.py must disable Cargo pipelining for kernel builds",
  )
  assert.ok(
    runRustTestsPy.includes('"chariox-kernel-state"'),
    "run-rust-tests.py must build and run chariox-kernel-state",
  )
  for (const group of groups) {
    assert.ok(
      runRustTestsPy.includes(`"${group}"`),
      `run-rust-tests.py must build and run ${group}`,
    )
  }
  assert.ok(
    runRustTestsPy.includes('"--no-default-features"'),
    "run-rust-tests.py must isolate each top-shell test group with --no-default-features",
  )
}

test("Cut 2 CI builds and runs chariox-kernel-state and all three kernel test groups exactly once", async () => {
  const [runRustTestsPy, rootCargoToml, kernelCargoToml] = await Promise.all([
    readFile(new URL("ci/run-rust-tests.py", import.meta.url), "utf8"),
    readFile(new URL("../Cargo.toml", import.meta.url), "utf8"),
    readFile(new URL("../apps/kernel/Cargo.toml", import.meta.url), "utf8"),
  ])
  assertKernelSplitCiContract({ ciYml: workflow, runRustTestsPy, rootCargoToml, kernelCargoToml })
})

test("Cut 2 CI contract fails when any test group or kernel crate is forgotten or duplicated", async () => {
  const [runRustTestsPy, rootCargoToml, kernelCargoToml] = await Promise.all([
    readFile(new URL("ci/run-rust-tests.py", import.meta.url), "utf8"),
    readFile(new URL("../Cargo.toml", import.meta.url), "utf8"),
    readFile(new URL("../apps/kernel/Cargo.toml", import.meta.url), "utf8"),
  ])
  const base = { ciYml: workflow, runRustTestsPy, rootCargoToml, kernelCargoToml }
  assertKernelSplitCiContract(base)

  const cases = [
    [
      "missing group-state in ci.yml",
      { ...base, ciYml: workflow.replace(/\n\s+- label:[^\n]*\n\s+target: group-state\n/, "\n") },
    ],
    [
      "missing group-runtime in ci.yml",
      { ...base, ciYml: workflow.replace(/\n\s+- label:[^\n]*\n\s+target: group-runtime\n/, "\n") },
    ],
    [
      "missing group-surface in ci.yml",
      { ...base, ciYml: workflow.replace(/\n\s+- label:[^\n]*\n\s+target: group-surface\n/, "\n") },
    ],
    [
      "missing state crate target in ci.yml",
      { ...base, ciYml: workflow.replace(/\n\s+- label:[^\n]*\n\s+target: state\n/, "\n") },
    ],
    [
      "duplicate target in ci.yml",
      {
        ...base,
        ciYml: workflow.replace(
          "            target: group-surface\n",
          "            target: group-surface\n          - label: dup\n            target: group-surface\n",
        ),
      },
    ],
    [
      "chariox-kernel-state left in --workspace (double-run)",
      { ...base, ciYml: workflow.replace(" --exclude chariox-kernel-state", "") },
    ],
    [
      "unwired kernel crate excluded from --workspace",
      {
        ...base,
        ciYml: workflow.replace(
          "--exclude chariox-kernel-state",
          "--exclude chariox-kernel-state --exclude chariox-kernel-device",
        ),
      },
    ],
    [
      "new test-group feature not wired into CI",
      {
        ...base,
        kernelCargoToml: kernelCargoToml.replace("test-group-surface = []", "test-group-surface = []\ntest-group-extra = []"),
      },
    ],
    [
      "chariox-kernel-state dropped from off-Linux check",
      { ...base, ciYml: workflow.replace(" -p chariox-kernel-state", "") },
    ],
    [
      "pipelining guard removed from rust-kernel-build",
      { ...base, ciYml: workflow.replace("      CARGO_BUILD_PIPELINING: false\n", "") },
    ],
    [
      "group-runtime missing from run-rust-tests.py",
      { ...base, runRustTestsPy: runRustTestsPy.replaceAll('"test-group-runtime"', '"removed"') },
    ],
  ]

  for (const [label, mutated] of cases) {
    assert.notDeepEqual(mutated, base, `mutation ${label} must change inputs`)
    assert.throws(() => assertKernelSplitCiContract(mutated), label)
  }
})
