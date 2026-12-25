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
  // actions/download-artifact@v4 strips execute bits, so downloaded test binaries start 0644.
  const downloaded = async (path, label) =>
    writeFile(
      path,
      `#!/bin/bash\nif [ "$1" = "--list" ]; then echo "${label}::$2::smoke: test"; exit 0; fi\necho "${label}=$1 node=$NODE"\n`,
      { mode: 0o644 },
    )
  await Promise.all([
    mkdir(bins),
    mkdir(tools),
    mkdir(join(root, "apps/kernel/base"), { recursive: true }),
    mkdir(join(root, "apps/kernel"), { recursive: true }),
    mkdir(join(root, "scripts/ci"), { recursive: true }),
  ])
  await Promise.all([
    copyFile(new URL("ci/delegated.sh", import.meta.url), join(root, "scripts/ci/delegated.sh")),
    writeFile(
      join(bins, "manifest.json"),
      JSON.stringify({
        base_test_binary: "kernel-base-tests",
        group_runtime_test_binary: "kernel-group-runtime-tests",
        group_surface_test_binary: "kernel-group-surface-tests",
      }),
    ),
    downloaded(join(bins, "kernel-base-tests"), "base"),
    downloaded(join(bins, "kernel-group-runtime-tests"), "group-runtime"),
    downloaded(join(bins, "kernel-group-surface-tests"), "group-surface"),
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
      `group-runtime=workflow_code node=${join(tools, "node")}`,
      `group-surface=workflow_code node=${join(tools, "node")}`,
      "",
    ].join("\n"),
  )
  // Missing chmod +x must fail closed on 0644 downloaded binaries (exit 126).
  await rm(join(bins, "kernel-base-tests"))
  await downloaded(join(bins, "kernel-base-tests"), "base")
  const noChmod = spawnSync(
    "bash",
    ["-e", "-o", "pipefail", "-c", script.replace(/^chmod \+x .*$/m, "# chmod removed")],
    {
      cwd: root,
      encoding: "utf8",
      env: { PATH: `${tools}:/usr/bin:/bin`, HOME: root, RUNNER_TEMP: root },
    },
  )
  assert.notEqual(noChmod.status, 0, "missing chmod +x must fail on 0644 downloaded binaries")

  // A 0-match filter must fail closed rather than silently passing.
  await rm(join(bins, "kernel-group-runtime-tests"))
  await writeFile(join(bins, "kernel-group-runtime-tests"), '#!/bin/bash\nif [ "$1" = "--list" ]; then echo "0 tests, 0 benchmarks"; exit 0; fi\n', { mode: 0o644 })
  const emptyFilter = spawnSync("bash", ["-e", "-o", "pipefail", "-c", script], {
    cwd: root,
    encoding: "utf8",
    env: { PATH: `${tools}:/usr/bin:/bin`, HOME: root, RUNNER_TEMP: root },
  })
  assert.notEqual(emptyFilter.status, 0, "0-match workflow_code filter must fail closed")
  assert.match(emptyFilter.stderr, /matched 0 tests/)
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
    "group_runtime_test_binary",
    "group_surface_test_binary",
  ]) {
    assert.ok(
      newestNodeStep.includes(key),
      `newest Node.js workflow_code step must run ${key}`,
    )
  }
  assert.ok(
    newestNodeStep.includes("chmod +x"),
    "newest Node.js workflow_code step must restore execute bits on downloaded binaries",
  )

  const rustJob = yamlJobBlock(ciYml, "rust")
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

  const wsJob = yamlJobBlock(ciYml, "rust-workspace-integration")
  assert.match(
    wsJob,
    /^\s*needs:\s*\[rust-kernel-build\]\s*$/m,
    "rust-workspace-integration must wait for rust-kernel-build to upload kernel-lib-bins",
  )
  assert.ok(
    wsJob.includes("uses: actions/download-artifact@v4") && wsJob.includes("name: kernel-lib-bins"),
    "rust-workspace-integration must download kernel-lib-bins",
  )
  assert.ok(
    wsJob.includes("sudo apt-get install -y bubblewrap") &&
      wsJob.indexOf("sudo apt-get install -y bubblewrap") < wsJob.indexOf("run-rust-tests.py workspace"),
    "rust-workspace-integration must install Bubblewrap before running workspace tests",
  )
  const wsMatch = wsJob.match(/--workspace-command\s+([^\n]+)/)
  assert.ok(wsMatch, "rust-workspace-integration job must declare --workspace-command")
  assert.ok(
    /run-rust-tests\.py\s+workspace[\s\S]*--base-shards\s+16[\s\S]*--prebuilt-dir\s+"\$RUNNER_TEMP\/kernel-lib-bins"[\s\S]*--workspace-command/.test(wsJob),
    "rust-workspace-integration must pass --base-shards 16 and --prebuilt-dir \"$RUNNER_TEMP/kernel-lib-bins\" to run-rust-tests.py workspace",
  )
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
    runRustTestsPy.includes('"chariox-kernel-base"'),
    "run-rust-tests.py must build and shard chariox-kernel-base",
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
      "group-runtime missing from run-rust-tests.py",
      { ...base, runRustTestsPy: runRustTestsPy.replaceAll('"test-group-runtime"', '"removed"') },
    ],
    [
      "base-shards 16 dropped from ci.yml workspace job",
      { ...base, ciYml: workflow.replace("--base-shards 16", "") },
    ],
    [
      "prebuilt-dir dropped from ci.yml workspace job",
      { ...base, ciYml: workflow.replace('--prebuilt-dir "$RUNNER_TEMP/kernel-lib-bins"\n          --workspace-command', "--workspace-command") },
    ],
    [
      "needs rust-kernel-build dropped from rust-workspace-integration",
      {
        ...base,
        ciYml: workflow.replace(
          "  rust-workspace-integration:\n    name: Rust (workspace and kernel integration)\n    needs: [rust-kernel-build]\n",
          "  rust-workspace-integration:\n    name: Rust (workspace and kernel integration)\n",
        ),
      },
    ],
  ]

  for (const [label, mutated] of cases) {
    assert.notDeepEqual(mutated, base, `mutation ${label} must change inputs`)
    assert.throws(() => assertKernelSplitCiContract(mutated), label)
  }
})
