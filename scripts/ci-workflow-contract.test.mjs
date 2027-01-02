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

test("CI pushes to main and next/** trigger automatically without PR concurrency cancellation", () => {
  const onBlock = workflow.slice(workflow.indexOf("\non:\n"), workflow.indexOf("\njobs:\n"))
  const pushMatch = onBlock.match(/^  push:\n    branches:\n((?:      - .+\n)+)/m)
  assert.ok(pushMatch, "on.push.branches must be declared in ci.yml")
  const branches = pushMatch[1]
    .trim()
    .split("\n")
    .map(line => line.replace(/^\s*-\s*/, "").replace(/^['"]|['"]$/g, ""))
  assert.deepEqual(branches, ["main", "next/**"])

  // A pull request from the same next/** branch uses its PR number as concurrency group, while
  // push runs use github.run_id and never enable cancel-in-progress.
  assert.match(workflow, /^concurrency:\n  group: ci-\$\{\{ github\.event\.pull_request\.number \|\| github\.run_id \}\}\n  cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}$/m)

  // Top-level job names stay unchanged for branch protection required checks.
  const jobsSection = workflow.slice(workflow.indexOf("\njobs:\n") + "\njobs:\n".length)
  const jobIds = [...jobsSection.matchAll(/^  ([a-z0-9-]+):\s*$/gm)].map(m => m[1])
  assert.deepEqual(jobIds, ["node", "python", "rust-kernel-build", "rust-kernel", "rust"])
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
  const matrixMatch = kernelJob.match(/\n\s+include:\n([\s\S]*?)(?:\n {4}steps:|$)/)
  assert.ok(matrixMatch, "rust-kernel must declare strategy.matrix.include")
  const entryBlocks = matrixMatch[1].split(/\n(?=\s+-\s+)/).filter(block => /^\s*(?:-\s+)?target:/m.test(block))
  const byTarget = new Map()
  for (const block of entryBlocks) {
    const target = block.match(/^\s*(?:-\s+)?target:\s*([a-z0-9_-]+)\s*$/m)?.[1]
    const shardRaw = block.match(/^\s*(?:-\s+)?shard:\s*(\d+)\s*$/m)?.[1]
    const shardsRaw = block.match(/^\s*(?:-\s+)?shards:\s*(\d+)\s*$/m)?.[1]
    assert.ok(target, `rust-kernel matrix entry missing target: ${block}`)
    assert.ok(shardRaw !== undefined && shardsRaw !== undefined, `rust-kernel matrix entry for "${target}" must declare explicit shard and shards`)
    const shard = Number(shardRaw)
    const shards = Number(shardsRaw)
    assert.ok(shards >= 1 && shard >= 0 && shard < shards, `invalid shard ${shard}/${shards} for "${target}"`)
    if (!byTarget.has(target)) byTarget.set(target, [])
    byTarget.get(target).push({ shard, shards })
  }
  const targets = [...byTarget.keys()]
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
  for (const [target, entries] of byTarget.entries()) {
    const total = entries[0].shards
    assert.ok(
      entries.every(e => e.shards === total),
      `rust-kernel target "${target}" has inconsistent shards values`,
    )
    const shardNums = entries.map(e => e.shard)
    assert.equal(
      new Set(shardNums).size,
      shardNums.length,
      `rust-kernel target "${target}" must not duplicate shards: ${shardNums.join(", ")}`,
    )
    assert.deepEqual(
      [...shardNums].sort((a, b) => a - b),
      Array.from({ length: total }, (_, i) => i),
      `rust-kernel target "${target}" must cover every shard 0..${total - 1} exactly once`,
    )
  }
  assert.ok(
    byTarget.get("group-runtime")[0].shards >= 3,
    "group-runtime must run in at least 3 parallel shards so each part stays under 60 min on an 8-core boat",
  )
  assert.match(
    kernelJob,
    /scripts\/ci\/run-rust-tests\.py kernel[\s\S]*--target "\$TEST_TARGET" --shard "\$TEST_SHARD" --shards "\$TEST_SHARDS"/,
    "rust-kernel must pass --target \"$TEST_TARGET\" --shard \"$TEST_SHARD\" --shards \"$TEST_SHARDS\" to run-rust-tests.py kernel",
  )
  assert.match(
    kernelJob,
    /^\s*TEST_TARGET:\s*\$\{\{\s*matrix\.target\s*\}\}\s*$/m,
    "rust-kernel must wire TEST_TARGET from matrix.target",
  )
  assert.match(
    kernelJob,
    /^\s*TEST_SHARD:\s*\$\{\{\s*matrix\.shard\s*\}\}\s*$/m,
    "rust-kernel must wire TEST_SHARD from matrix.shard",
  )
  assert.match(
    kernelJob,
    /^\s*TEST_SHARDS:\s*\$\{\{\s*matrix\.shards\s*\}\}\s*$/m,
    "rust-kernel must wire TEST_SHARDS from matrix.shards",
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

  const wsMatch = rustJob.match(/--workspace-command\s+([^\n]+)/)
  assert.ok(wsMatch, "rust job must declare --workspace-command")
  assert.ok(
    /run-rust-tests\.py\s+workspace[\s\S]*--base-shards\s+16[\s\S]*--workspace-command/.test(rustJob),
    "rust workspace job must shard chariox-kernel-base into 16 parts via --base-shards 16",
  )
  const maxWorkersMatch = rustJob.match(
    /run-rust-tests\.py\s+workspace[\s\S]*--max-workers\s+([1-9]\d*)[\s\S]*--workspace-command/,
  )
  assert.ok(
    maxWorkersMatch && Number(maxWorkersMatch[1]) === 4,
    "rust workspace job must pin parallel test workers with --max-workers 4 instead of taking concurrency from the machine",
  )
  const rustSteps = rustJob.split(/\n      - name: /).slice(1)
  for (const step of rustSteps) {
    const stepName = step.split("\n", 1)[0]
    if (/\bcargo test\b/.test(step) && !step.includes("run-rust-tests.py")) {
      const hasFixedThreads =
        /RUST_TEST_THREADS:\s*['"]?[1-9]\d*['"]?/.test(step) ||
        /--test-threads(?:=|\s+)[1-9]\d*\b/.test(step)
      assert.ok(
        hasFixedThreads,
        `rust step "${stepName}" invokes cargo test without a fixed RUST_TEST_THREADS or --test-threads count`,
      )
    }
    if (stepName === "Native display worker") {
      assert.ok(
        /node --test\s+--test-concurrency=[1-9]\d*\b/.test(step),
        "Native display worker node --test step must set a fixed --test-concurrency",
      )
    }
  }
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
      { ...base, ciYml: workflow.replace(/\n\s+- label:[^\n]*\n\s+target: group-state\n\s+shard: 0\n\s+shards: 1\n/, "\n") },
    ],
    [
      "missing one group-runtime shard (2/3) in ci.yml",
      { ...base, ciYml: workflow.replace(/\n\s+- label: kernel library \(runtime group 2\/3\)\n\s+target: group-runtime\n\s+shard: 1\n\s+shards: 3\n/, "\n") },
    ],
    [
      "duplicate group-runtime shard (0/3) in ci.yml",
      {
        ...base,
        ciYml: workflow.replace(
          "          - label: kernel library (runtime group 2/3)\n            target: group-runtime\n            shard: 1\n            shards: 3\n",
          "          - label: kernel library (runtime group 2/3)\n            target: group-runtime\n            shard: 0\n            shards: 3\n",
        ),
      },
    ],
    [
      "inconsistent shards count on group-runtime in ci.yml",
      {
        ...base,
        ciYml: workflow.replace(
          "          - label: kernel library (runtime group 3/3)\n            target: group-runtime\n            shard: 2\n            shards: 3\n",
          "          - label: kernel library (runtime group 3/3)\n            target: group-runtime\n            shard: 2\n            shards: 4\n",
        ),
      },
    ],
    [
      "hardcoded --shard 0 --shards 1 in rust-kernel step",
      {
        ...base,
        ciYml: workflow.replace('--shard "$TEST_SHARD" --shards "$TEST_SHARDS"', "--shard 0 --shards 1"),
      },
    ],
    [
      "missing group-surface in ci.yml",
      { ...base, ciYml: workflow.replace(/\n\s+- label:[^\n]*\n\s+target: group-surface\n\s+shard: 0\n\s+shards: 1\n/, "\n") },
    ],
    [
      "missing state crate target in ci.yml",
      { ...base, ciYml: workflow.replace(/\n\s+- label:[^\n]*\n\s+target: state\n\s+shard: 0\n\s+shards: 1\n/, "\n") },
    ],
    [
      "duplicate target in ci.yml",
      {
        ...base,
        ciYml: workflow.replace(
          "            target: group-surface\n            shard: 0\n            shards: 1\n",
          "            target: group-surface\n            shard: 0\n            shards: 1\n          - label: dup\n            target: group-surface\n            shard: 0\n            shards: 1\n",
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
      "max-workers 4 dropped from ci.yml workspace job (falls back to machine CPUs)",
      { ...base, ciYml: workflow.replace("          --max-workers 4\n", "") },
    ],
    [
      "fixed RUST_TEST_THREADS dropped from Native display worker step",
      { ...base, ciYml: workflow.replace("          RUST_TEST_THREADS: '4'\n", "") },
    ],
    [
      "fixed RUST_TEST_THREADS dropped from Client protocol conformance gate step",
      { ...base, ciYml: workflow.replace("        env:\n          RUST_TEST_THREADS: '1'\n", "") },
    ],
    [
      "fixed --test-concurrency dropped from Native display worker node --test step",
      { ...base, ciYml: workflow.replace("node --test --test-concurrency=4 apps/browser-display/", "node --test apps/browser-display/") },
    ],
  ]

  for (const [label, mutated] of cases) {
    assert.notDeepEqual(mutated, base, `mutation ${label} must change inputs`)
    assert.throws(() => assertKernelSplitCiContract(mutated), label)
  }
})

test("node CI job runs workspace tests with --no-bail and fails non-zero listing all failing packages", async t => {
  const { nodeTestGroups, verifyNodeCiShardCoverage } = await import("./run-node-tests.mjs")
  const pkg = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"))
  const shardJobStart = workflow.indexOf("\n  node-shard:\n")
  const gateJobStart = workflow.indexOf("\n  node:\n", shardJobStart + 1)
  const nextJobStart = workflow.indexOf("\n  python:\n", gateJobStart + 1)
  assert.ok(shardJobStart >= 0 && gateJobStart > shardJobStart && nextJobStart > gateJobStart, "node-shard and closing node gate job blocks must exist in ci.yml")
  const nodeJob = workflow.slice(shardJobStart, gateJobStart)
  assert.match(nodeJob, /node scripts\/run-node-tests\.mjs --no-bail --shard "\$\{\{ matrix\.shard \}\}"/)
  assert.equal(pkg.scripts.test, "node scripts/run-node-tests.mjs")
  verifyNodeCiShardCoverage({ workflowSource: workflow })
  const groups = nodeTestGroups({ noBail: true })
  assert.deepEqual(
    groups.map(group => group.name),
    ["root-scripts", "review-regressions", "slice-provisioner", "browser-session-import", "workspace-packages"],
  )
  assert.ok(groups[0].args.includes("scripts/drills/live-drill-record.test.mjs"))
  assert.deepEqual(groups[1].args, ["run", "test:review-regressions"])
  assert.deepEqual(groups[2].args, ["run", "test:slice-provisioner"])
  assert.deepEqual(groups[3].args, ["run", "test:browser-session-import"])
  assert.deepEqual(groups[4].args, ["-r", "--no-bail", "--workspace-concurrency=1", "run", "test"])

  const root = await mkdtemp(join(tmpdir(), "pnpm-no-bail-proof-"))
  t.after(() => rm(root, { recursive: true, force: true }))
  await writeFile(join(root, "pnpm-workspace.yaml"), 'packages:\n  - "pkgs/*"\n')
  await writeFile(join(root, "package.json"), JSON.stringify({ name: "proof-root", private: true, packageManager: "pnpm@9.15.0" }))
  const writePkg = async (name, exitCode) => {
    const dir = join(root, "pkgs", name)
    await mkdir(dir, { recursive: true })
    await writeFile(join(dir, "package.json"), JSON.stringify({
      name: `@proof/${name}`,
      version: "1.0.0",
      scripts: { test: `node -e "console.log('ran ${name}'); process.exit(${exitCode})"` },
    }))
  }
  await writePkg("first-red", 1)
  await writePkg("middle-green", 0)
  await writePkg("second-red", 1)

  const red = spawnSync("pnpm", ["-r", "--no-bail", "--workspace-concurrency=1", "run", "test"], { cwd: root, encoding: "utf8" })
  const redOut = `${red.stdout}\n${red.stderr}`
  assert.notEqual(red.status, 0, `expected non-zero exit when two packages fail:\n${redOut}`)
  assert.match(redOut, /@proof\/first-red/, "first failing package must be listed")
  assert.match(redOut, /@proof\/second-red/, "second failing package must be listed")
  assert.match(redOut, /ran middle-green/, "green package between failures must still run")

  await writePkg("first-red", 0)
  await writePkg("second-red", 0)
  const green = spawnSync("pnpm", ["-r", "--no-bail", "--workspace-concurrency=1", "run", "test"], { cwd: root, encoding: "utf8" })
  assert.equal(green.status, 0, `expected exit 0 when all packages pass:\n${green.stdout}\n${green.stderr}`)
})

function assertSetupEnrollmentDrillGate(source) {
  const rustJob = yamlJobBlock(source, "rust")
  const wsTestIdx = rustJob.indexOf("      - name: Test workspace packages and kernel integration\n")
  const pnpmStepIdx = rustJob.indexOf("      - name: Set up pnpm for Setup enrollment drill\n")
  const drillStepIdx = rustJob.indexOf("      - name: Setup enrollment drill\n")
  assert.ok(wsTestIdx >= 0, "rust job must include Test workspace packages and kernel integration")
  assert.ok(pnpmStepIdx > wsTestIdx, "rust job must set up pnpm after kernel integration tests for the Setup enrollment drill")
  assert.ok(drillStepIdx > pnpmStepIdx, "rust job must run Setup enrollment drill after setting up pnpm")

  const sliceStep = start => {
    const end = rustJob.indexOf("\n      - name:", start + 1)
    return rustJob.slice(start, end < 0 ? undefined : end)
  }
  const pnpmStep = sliceStep(pnpmStepIdx)
  assert.match(pnpmStep, /^        if: matrix\.suite == 'workspace' && matrix\.part == 'tests'$/m)
  assert.match(pnpmStep, /^        uses: pnpm\/action-setup@v4$/m)

  const drillStep = sliceStep(drillStepIdx)
  assert.match(drillStep, /^        if: matrix\.suite == 'workspace' && matrix\.part == 'tests'$/m)
  assert.doesNotMatch(drillStep, /^\s*continue-on-error:/m, "Setup enrollment drill cannot ignore failures")
  const runBody = drillStep.split("        run: |\n")[1]
  assert.ok(runBody, "Setup enrollment drill must have a shell run block")
  const script = runBody
    .split("\n")
    .filter(line => line.startsWith("          "))
    .map(line => line.slice(10))
    .join("\n")
  assert.doesNotMatch(script, /\|\||set \+e|;\s*true\b/, "Setup enrollment drill must not mask failures")
  assert.match(script, /pnpm install --frozen-lockfile --ignore-scripts --filter @chariox\/kernel-client/)
  assert.match(script, /scripts\/ci\/delegated\.sh node --test apps\/setup\/enrollment-drill\.test\.mjs/)
  return script
}

test("row 2200: CI runs apps/setup/enrollment-drill.test.mjs against the built chariox-kernel binary", async t => {
  const script = assertSetupEnrollmentDrillGate(workflow)

  for (const [label, target, replacement] of [
    ["removed drill step", "      - name: Setup enrollment drill\n", "      - name: Skipped\n"],
    ["removed pnpm setup", "      - name: Set up pnpm for Setup enrollment drill\n", "      - name: Skipped\n"],
    ["masked failure", "apps/setup/enrollment-drill.test.mjs", "apps/setup/enrollment-drill.test.mjs || true"],
    [
      "continue-on-error added",
      "      - name: Setup enrollment drill\n",
      "      - name: Setup enrollment drill\n        continue-on-error: true\n",
    ],
  ]) {
    const mutated = workflow.replace(target, replacement)
    assert.notEqual(mutated, workflow, `mutation ${label} must change workflow`)
    assert.throws(() => assertSetupEnrollmentDrillGate(mutated), label)
  }

  const root = await mkdtemp(join(tmpdir(), "setup-enrollment-ci-"))
  t.after(() => rm(root, { recursive: true, force: true }))
  const tools = join(root, "tools")
  const defaultBinDir = join(root, "target/debug")
  const customTarget = join(root, "custom-target")
  const customBinDir = join(customTarget, "debug")
  const program = async (path, text, mode = 0o755) => writeFile(path, `#!/bin/bash\n${text}\n`, { mode })
  await Promise.all([
    mkdir(tools, { recursive: true }),
    mkdir(defaultBinDir, { recursive: true }),
    mkdir(customBinDir, { recursive: true }),
    mkdir(join(root, "scripts/ci"), { recursive: true }),
  ])
  await Promise.all([
    copyFile(new URL("ci/delegated.sh", import.meta.url), join(root, "scripts/ci/delegated.sh")),
    program(join(tools, "pnpm"), 'echo "pnpm:$*"'),
    program(join(tools, "node"), 'echo "node:$*:kernel=$CHARIOX_BYOM_DRILL_KERNEL"'),
    program(join(tools, "sudo"), `exec env -i PATH="${tools}:/usr/bin:/bin" "$@"`),
    program(
      join(tools, "systemd-run"),
      'keep=(); while [ "$1" != -- ]; do case "$1" in --setenv=*) keep+=("${1#--setenv=}");; esac; shift; done; shift; exec env -i "${keep[@]}" "$@"',
    ),
    program(join(defaultBinDir, "chariox-kernel"), "exit 0"),
    program(join(customBinDir, "chariox-kernel"), "exit 0"),
  ])

  const baseEnv = { PATH: `${tools}:/usr/bin:/bin`, HOME: root }
  const defaultRun = spawnSync("bash", ["-e", "-o", "pipefail", "-c", script], {
    cwd: root,
    encoding: "utf8",
    env: baseEnv,
  })
  assert.equal(defaultRun.status, 0, defaultRun.stderr)
  assert.equal(
    defaultRun.stdout,
    [
      "pnpm:install --frozen-lockfile --ignore-scripts --filter @chariox/kernel-client",
      `node:--test apps/setup/enrollment-drill.test.mjs:kernel=${join(defaultBinDir, "chariox-kernel")}`,
      "",
    ].join("\n"),
  )

  const customRun = spawnSync("bash", ["-e", "-o", "pipefail", "-c", script], {
    cwd: root,
    encoding: "utf8",
    env: { ...baseEnv, CARGO_TARGET_DIR: customTarget },
  })
  assert.equal(customRun.status, 0, customRun.stderr)
  assert.equal(
    customRun.stdout,
    [
      "pnpm:install --frozen-lockfile --ignore-scripts --filter @chariox/kernel-client",
      `node:--test apps/setup/enrollment-drill.test.mjs:kernel=${join(customBinDir, "chariox-kernel")}`,
      "",
    ].join("\n"),
  )

  await rm(join(customBinDir, "chariox-kernel"))
  const missingRun = spawnSync("bash", ["-e", "-o", "pipefail", "-c", script], {
    cwd: root,
    encoding: "utf8",
    env: { ...baseEnv, CARGO_TARGET_DIR: customTarget },
  })
  assert.notEqual(missingRun.status, 0, "missing debug/chariox-kernel must fail closed")

  await program(join(customBinDir, "chariox-kernel"), "exit 0", 0o644)
  const nonExecRun = spawnSync("bash", ["-e", "-o", "pipefail", "-c", script], {
    cwd: root,
    encoding: "utf8",
    env: { ...baseEnv, CARGO_TARGET_DIR: customTarget },
  })
  assert.notEqual(nonExecRun.status, 0, "non-executable debug/chariox-kernel must fail closed")
})

function assertKernelLibBinsDownloadContract(source) {
  const jobsStart = source.indexOf("\njobs:\n")
  assert.ok(jobsStart >= 0, "workflow must declare jobs:")
  const jobsText = source.slice(jobsStart + "\njobs:\n".length)
  const jobNames = [...jobsText.matchAll(/^ {2}([a-z][a-z0-9_-]*):\s*$/gm)].map(m => m[1])
  const consumers = []
  for (const jobName of jobNames) {
    const block = yamlJobBlock(source, jobName)
    const downloadsKernelBins =
      /uses:\s*actions\/download-artifact@v4[\s\S]*?name:\s*kernel-lib-bins\b/.test(block) ||
      /kernel-lib-bins/.test(block) && !/uses:\s*actions\/upload-artifact@v4[\s\S]*?name:\s*kernel-lib-bins\b/.test(block)
    if (!downloadsKernelBins) continue
    consumers.push(jobName)

    const stepsStart = block.indexOf("\n    steps:\n")
    assert.ok(stepsStart >= 0, `job "${jobName}" must declare steps`)
    const stepsText = block.slice(stepsStart + "\n    steps:\n".length)
    const steps = stepsText.split(/\n(?= {6}- )/)

    const findIdx = name => steps.findIndex(s => s.includes(`- name: ${name}\n`) || s.trimStart().startsWith(`- name: ${name}\n`))
    const dl1Idx = findIdx("Download kernel library test binaries")
    const verify1Idx = findIdx("Verify kernel library test binaries (attempt 1)")
    const dl2Idx = findIdx("Retry download of kernel library test binaries")
    const verifyFinalIdx = findIdx("Verify kernel library test binaries")
    const firstConsumerIdx = steps.findIndex(
      (s, i) =>
        i > dl1Idx &&
        i !== verify1Idx &&
        i !== dl2Idx &&
        i !== verifyFinalIdx &&
        s.includes("kernel-lib-bins"),
    )

    assert.ok(dl1Idx >= 0, `job "${jobName}" missing initial kernel-lib-bins download step`)
    assert.ok(verify1Idx > dl1Idx, `job "${jobName}" must verify kernel-lib-bins immediately after attempt 1`)
    assert.ok(dl2Idx > verify1Idx, `job "${jobName}" must retry kernel-lib-bins download when attempt 1 is incomplete`)
    assert.ok(verifyFinalIdx > dl2Idx, `job "${jobName}" must verify kernel-lib-bins after retry`)
    assert.ok(
      firstConsumerIdx > verifyFinalIdx,
      `job "${jobName}" must complete final kernel-lib-bins verification before any step uses kernel-lib-bins`,
    )

    for (const [label, step] of [
      ["initial download", steps[dl1Idx]],
      ["retry download", steps[dl2Idx]],
    ]) {
      assert.match(step, /uses:\s*actions\/download-artifact@v4/, `${jobName} ${label} must use download-artifact@v4`)
      const timeoutMatch = step.match(/^\s+timeout-minutes:\s*(\d+)\s*$/m)
      assert.ok(timeoutMatch && Number(timeoutMatch[1]) >= 25, `${jobName} ${label} must declare timeout-minutes >= 25 for ~847 MB Azure-throttled transfers`)
      assert.match(step, /^\s+name:\s*kernel-lib-bins\s*$/m, `${jobName} ${label} must download kernel-lib-bins`)
    }

    const v1 = steps[verify1Idx]
    assert.match(v1, /scripts\/ci\/run-rust-tests\.py verify-prebuilt-bins/, `${jobName} attempt 1 verify must run verify-prebuilt-bins`)
    assert.match(v1, /--expected-commit "\$GITHUB_SHA"/, `${jobName} attempt 1 verify must check $GITHUB_SHA`)
    assert.match(v1, /rm -rf "\$RUNNER_TEMP\/kernel-lib-bins"/, `${jobName} attempt 1 verify must clear partial download before retry`)
    assert.match(steps[dl2Idx], /if:\s*steps\.verify-kernel-lib-bins-1\.outputs\.complete != 'true'/, `${jobName} retry must gate on attempt 1 verify`)

    const vFinal = steps[verifyFinalIdx]
    assert.match(vFinal, /scripts\/ci\/run-rust-tests\.py verify-prebuilt-bins/, `${jobName} final verify must run verify-prebuilt-bins`)
    assert.match(vFinal, /--expected-commit "\$GITHUB_SHA"/, `${jobName} final verify must check $GITHUB_SHA`)
    assert.doesNotMatch(vFinal, /^\s*continue-on-error:/m, `${jobName} final verify must not ignore failures`)
    assert.doesNotMatch(vFinal, /^\s*if:/m, `${jobName} final verify must run unconditionally`)
    assert.doesNotMatch(vFinal, /\|\||set \+e|;\s*true\b/, `${jobName} final verify must not mask failures`)
  }
  assert.deepEqual(consumers, ["rust-kernel"], "every kernel-lib-bins consumer job must be covered")
}

test("row 2551: every kernel-lib-bins consumer checks manifest.json + binaries, retries with timeout, and fails closed", () => {
  assertKernelLibBinsDownloadContract(workflow)

  const mutations = [
    ["drop attempt 1 timeout-minutes", workflow.replace("        timeout-minutes: 30\n        continue-on-error: true", "        continue-on-error: true")],
    ["shrink attempt 1 timeout-minutes below throttled transfer time", workflow.replace("        timeout-minutes: 30\n        continue-on-error: true", "        timeout-minutes: 5\n        continue-on-error: true")],
    ["drop retry download step", workflow.replace("      - name: Retry download of kernel library test binaries\n", "      - name: Removed retry\n")],
    ["drop partial cleanup rm -rf", workflow.replace('rm -rf "$RUNNER_TEMP/kernel-lib-bins"', "# no cleanup")],
    ["mask final verify with continue-on-error", workflow.replace("      - name: Verify kernel library test binaries\n        run:", "      - name: Verify kernel library test binaries\n        continue-on-error: true\n        run:")],
    ["drop final verify-prebuilt-bins step", workflow.replace("      - name: Verify kernel library test binaries\n", "      - name: Skipped final verify\n")],
  ]
  for (const [label, mutated] of mutations) {
    assert.notEqual(mutated, workflow, `mutation ${label} must change workflow`)
    assert.throws(() => assertKernelLibBinsDownloadContract(mutated), label)
  }
})

test("row 2551: workflow verify steps clear cut-off downloads on attempt 1 and fail closed on final verify", async t => {
  const kernelJob = yamlJobBlock(workflow, "rust-kernel")
  const v1Start = kernelJob.indexOf("      - name: Verify kernel library test binaries (attempt 1)\n")
  const v1End = kernelJob.indexOf("\n      - name:", v1Start + 1)
  const v1Script = kernelJob
    .slice(v1Start, v1End)
    .split("        run: |\n")[1]
    .split("\n")
    .map(line => line.slice(10))
    .join("\n")

  const vFinalStart = kernelJob.indexOf("      - name: Verify kernel library test binaries\n")
  const vFinalEnd = kernelJob.indexOf("\n      - name:", vFinalStart + 1)
  const vFinalCmd = kernelJob
    .slice(vFinalStart, vFinalEnd)
    .split("        run: >-\n")[1]
    .split("\n")
    .map(line => line.trim())
    .filter(Boolean)
    .join(" ")

  const root = await mkdtemp(join(tmpdir(), "row2551-ci-verify-"))
  t.after(() => rm(root, { recursive: true, force: true }))
  const runnerTemp = join(root, "runner-temp")
  const binsDir = join(runnerTemp, "kernel-lib-bins")
  const githubOutput = join(root, "github-output")
  await mkdir(binsDir, { recursive: true })
  await writeFile(join(binsDir, "partial.tmp"), "cut-off")
  await writeFile(githubOutput, "")

  const repoRoot = new URL("..", import.meta.url).pathname
  const head = spawnSync("git", ["rev-parse", "HEAD"], { cwd: repoRoot, encoding: "utf8" }).stdout.trim()

  // Attempt 1 with a cut-off download (no manifest.json) must output complete=false and remove the partial dir.
  const attempt1 = spawnSync("bash", ["-e", "-o", "pipefail", "-c", v1Script], {
    cwd: repoRoot,
    encoding: "utf8",
    env: { ...process.env, RUNNER_TEMP: runnerTemp, GITHUB_SHA: head, GITHUB_OUTPUT: githubOutput },
  })
  assert.equal(attempt1.status, 0, attempt1.stderr)
  assert.match(await readFile(githubOutput, "utf8"), /^complete=false$/m)
  assert.match(attempt1.stderr, /retrying/)
  const leftover = spawnSync("test", ["-e", binsDir])
  assert.notEqual(leftover.status, 0, "attempt 1 verify must remove partial kernel-lib-bins directory before retry")

  // Final verify on a still-incomplete download must fail closed in that step with a clear sentence.
  await mkdir(binsDir, { recursive: true })
  const finalRed = spawnSync("bash", ["-e", "-o", "pipefail", "-c", vFinalCmd], {
    cwd: repoRoot,
    encoding: "utf8",
    env: { ...process.env, RUNNER_TEMP: runnerTemp, GITHUB_SHA: head },
  })
  assert.notEqual(finalRed.status, 0, "final verify must fail closed when download is still incomplete")
  assert.match(finalRed.stderr, /Download of kernel-lib-bins is incomplete or corrupted: missing manifest\.json/)
  assert.doesNotMatch(finalRed.stderr, /Traceback/)
})
