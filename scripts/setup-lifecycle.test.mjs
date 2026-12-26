// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { chmod, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import {
  DEFAULT_RUN_SECONDS,
  assertBareHost,
  fetchAllTurns,
  findInstalledSliceProvisioner,
  findUninstallLeftovers,
  findUserDataLoss,
  formatCellReport,
  parseArgs,
  pathEntryExists,
  pathsForHost,
  runLifecycle,
  snapshotPreExisting,
  teardownCreatedArtifacts,
} from "./drills/setup-lifecycle.mjs"
import {
  chooseOfflineModelReply,
  createLoopbackBundleServer,
  createLoopbackModelServer,
} from "./drills/setup-lifecycle-cloud.test-support.mjs"

const RUNNER = fileURLToPath(new URL("./drills/run-setup-lifecycle.sh", import.meta.url))

test("parseArgs validates --setup or --bundle-dir, URL scheme, --model, --leave-clean, and --run-seconds", () => {
  assert.deepEqual(parseArgs(["--help"]), { help: true })
  assert.deepEqual(parseArgs(["--setup", "https://example.test/install.sh", "--evidence", "/tmp/ev"]), {
    help: false,
    setupUrl: "https://example.test/install.sh",
    bundleDir: null,
    evidence: "/tmp/ev",
    runSeconds: DEFAULT_RUN_SECONDS,
    model: null,
    leaveClean: false,
  })
  assert.deepEqual(parseArgs([
    "--bundle-dir", "/tmp/bundle",
    "--evidence", "/tmp/ev",
    "--run-seconds", "60",
    "--model", "openai/gpt-4o-mini",
    "--leave-clean",
  ]), {
    help: false,
    setupUrl: null,
    bundleDir: "/tmp/bundle",
    evidence: "/tmp/ev",
    runSeconds: 60,
    model: "openai/gpt-4o-mini",
    leaveClean: true,
  })
  assert.throws(() => parseArgs(["--evidence", "/tmp/ev"]), /--setup or --bundle-dir is required/)
  assert.throws(
    () => parseArgs(["--setup", "https://example.test/install.sh", "--bundle-dir", "/tmp/b", "--evidence", "/tmp/ev"]),
    /not both/,
  )
  assert.throws(() => parseArgs(["--setup", "https://example.test/install.sh"]), /--evidence is required/)
  assert.throws(() => parseArgs(["--setup", "file:///tmp/install.sh", "--evidence", "/tmp/ev"]), /http:\/\/ or https:\/\//)
  assert.throws(() => parseArgs(["--setup", "https://example.test/install.sh", "--evidence", "/tmp/ev", "--run-seconds", "-5"]), /non-negative/)
  assert.throws(() => parseArgs(["--unknown", "1"]), /Invalid argument/)
})

test("assertBareHost refuses root and hosts that already have Chariox installed or leftover artifacts", () => {
  assert.throws(() => assertBareHost({ uid: 0, home: "/root", exists: () => false }), /non-root user/)
  const paths = pathsForHost("/home/customer", 1000)
  for (const leftover of [
    paths.root,
    paths.state,
    paths.nodeDir,
    paths.buildToolchainDir,
    paths.providersDir,
    paths.cliLink,
    paths.unitFile,
    "/etc/apparmor.d/chariox-bwrap",
    "/usr/lib/chariox/browser",
  ]) {
    assert.throws(
      () => assertBareHost({ uid: 1000, home: "/home/customer", exists: p => p === leftover }),
      err => err.message.includes("already has Chariox") && err.message.includes(leftover),
      `must refuse host when ${leftover} exists and name the path`,
    )
  }
  assert.equal(
    assertBareHost({ uid: 1000, home: "/home/customer", exists: () => false }).root,
    paths.root,
  )
})

test("teardownCreatedArtifacts removes run-created Node.js, build-toolchain, providers, and system files while keeping pre-existing ones", () => {
  const paths = pathsForHost("/home/customer", 1000)
  const preExisting = snapshotPreExisting(paths, p => p === "/etc/apparmor.d/chariox-bwrap")
  const present = new Set([
    paths.root,
    paths.state,
    paths.workDir,
    paths.nodeDir,
    paths.buildToolchainDir,
    paths.providersDir,
    "/etc/apparmor.d/chariox-bwrap",
    "/usr/lib/chariox/browser",
  ])
  const removed = []
  const removedSystem = []
  teardownCreatedArtifacts({
    paths,
    preExisting,
    exists: p => present.has(p),
    remove: p => { removed.push(p); present.delete(p) },
    removeSystem: p => { removedSystem.push(p); present.delete(p) },
    rmdirIfEmpty: () => {},
  })
  assert.ok(removed.includes(paths.nodeDir))
  assert.ok(removed.includes(paths.buildToolchainDir))
  assert.ok(removed.includes(paths.providersDir))
  assert.deepEqual(removedSystem, ["/usr/lib/chariox/browser"])
  assert.equal(present.has("/etc/apparmor.d/chariox-bwrap"), true, "pre-existing host file must be preserved")
  assert.equal(present.has(paths.nodeDir), false)
  assert.equal(present.has(paths.providersDir), false)
})

test("findUninstallLeftovers catches every Chariox artifact, drop-in, Node.js, build-toolchain, host file, and lingering process", () => {
  const paths = pathsForHost("/home/customer", 1000)
  const preExisting = snapshotPreExisting(paths, () => false)

  assert.deepEqual(
    findUninstallLeftovers({
      paths,
      preExisting,
      loadState: "not-found",
      dropInPaths: "",
      runningProcesses: ["1234 /usr/bin/bash"],
      exists: p => p === paths.state || p === paths.workDir,
      listDir: () => [],
    }),
    [],
  )

  const present = new Set([
    paths.root,
    paths.lock,
    paths.cliLink,
    paths.setupLink,
    paths.unitFile,
    paths.wantsLink,
    paths.dropIns,
    paths.nodeDir,
    paths.buildToolchainDir,
    "/etc/apparmor.d/chariox-bwrap",
    "/usr/lib/chariox/browser",
  ])
  const leftovers = findUninstallLeftovers({
    paths,
    preExisting,
    loadState: "loaded",
    dropInPaths: paths.ownDropIn,
    runningProcesses: [`4321 ${paths.root}/current/bin/chariox-kernel`, "ps lookup failed: EACCES"],
    exists: p => present.has(p),
    listDir: () => [".setup-stale"],
  })
  assert.ok(leftovers.some(line => line.includes(paths.root)))
  assert.ok(leftovers.some(line => line.includes(paths.setupLink)))
  assert.ok(leftovers.some(line => line.includes(paths.nodeDir)))
  assert.ok(leftovers.some(line => line.includes(paths.buildToolchainDir)))
  assert.ok(leftovers.some(line => line.includes("/etc/apparmor.d/chariox-bwrap")))
  assert.ok(leftovers.some(line => line.includes("/usr/lib/chariox/browser")))
  assert.ok(leftovers.some(line => line.includes("LoadState")))
  assert.ok(leftovers.some(line => line.includes("DropInPaths")))
  assert.ok(leftovers.some(line => line.includes(".setup-stale")))
  assert.ok(leftovers.some(line => line.includes("lingering Chariox process")))
  assert.ok(leftovers.some(line => line.includes("ps lookup failed: EACCES")))

  const preWithBwrap = snapshotPreExisting(paths, p => p === "/etc/apparmor.d/chariox-bwrap")
  assert.deepEqual(
    findUninstallLeftovers({
      paths,
      preExisting: preWithBwrap,
      loadState: "not-found",
      dropInPaths: "",
      runningProcesses: [],
      exists: p => p === "/etc/apparmor.d/chariox-bwrap",
      listDir: () => [],
    }),
    [],
  )
})

test("findInstalledSliceProvisioner checks release-bundle and runtime-rootfs layouts and reports missing provisioner", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-r2302-slice-ctx-"))
  t.after(() => rm(dir, { recursive: true, force: true }))

  // Missing slice-build-context fails by naming expected provisioner paths.
  const missing = findInstalledSliceProvisioner(dir)
  assert.equal(missing.found, false)
  assert.equal(missing.path, null)
  assert.ok(missing.checked.some(p => p.includes("share/chariox/slice-build-context")))
  assert.ok(missing.checked.some(p => p.includes("usr/lib/chariox/slice-build-context")))

  // Release-bundle layout passes when executable.
  const bundleProv = join(dir, "current/share/chariox/slice-build-context/apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh")
  await mkdir(dirname(bundleProv), { recursive: true })
  await writeFile(bundleProv, "#!/bin/sh\n", { mode: 0o644 })
  assert.equal(findInstalledSliceProvisioner(dir).found, false)
  await chmod(bundleProv, 0o755)
  const foundBundle = findInstalledSliceProvisioner(dir)
  assert.equal(foundBundle.found, true)
  assert.equal(foundBundle.path, bundleProv)

  // Runtime-rootfs layout also passes.
  await rm(join(dir, "current"), { recursive: true, force: true })
  const rootfsProv = join(dir, "current/usr/lib/chariox/slice-build-context/apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh")
  await mkdir(dirname(rootfsProv), { recursive: true })
  await writeFile(rootfsProv, "#!/bin/sh\n", { mode: 0o755 })
  const foundRootfs = findInstalledSliceProvisioner(dir)
  assert.equal(foundRootfs.found, true)
  assert.equal(foundRootfs.path, rootfsProv)
})

test("fetchAllTurns follows next_cursor past the 20-turn outline cap to find the initial remembered word", async () => {
  const calls = []
  const allFakeTurns = Array.from({ length: 35 }, (_, idx) => ({
    prompt_id: `p-${idx + 1}`,
    user_prompt: { text: idx === 0 ? "Remember this word: kiwi-abc123. Answer with OK only." : "Answer with OK only." },
    lifecycle: "completed",
  }))
  const rpc = async req => {
    const o = req.GetSessionHistoryOutline
    calls.push(o.cursor ?? null)
    const before = o.cursor?.before_sequence ?? 36
    const start = Math.max(0, before - 1 - 20)
    const end = before - 1
    const slice = allFakeTurns.slice(start, end)
    return {
      SessionHistoryOutline: {
        agents: [{
          turns: slice,
          next_cursor: start > 0 ? { before_sequence: start + 1 } : null,
        }],
      },
    }
  }
  const turns = await fetchAllTurns(rpc, "room-1", "agent-1")
  assert.equal(calls.length, 2)
  assert.equal(turns.length, 35)
  const initial = turns.find(turn => turn.prompt_id === "p-1")
  assert.ok(initial && JSON.stringify(initial).includes("kiwi-abc123"))
})

test("createLoopbackBundleServer serves candidate files safely and refuses path traversal", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-r2302-bundle-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const bundleDir = join(dir, "bundle")
  await mkdir(join(bundleDir, "v0.3.0"), { recursive: true })
  await writeFile(join(bundleDir, "chariox-setup"), "#!/bin/sh\nexit 0\n", { mode: 0o755 })
  await writeFile(join(bundleDir, "v0.3.0/chariox-0.3.0-linux-x64.manifest.json"), '{"ok":true}')
  await writeFile(join(dir, "secret.txt"), "outside")
  await symlink(join(dir, "secret.txt"), join(bundleDir, "escape.txt"))

  const srv = await createLoopbackBundleServer(bundleDir)
  t.after(() => srv.stop())

  const ok = await fetch(`${srv.releaseBase}/v0.3.0/chariox-0.3.0-linux-x64.manifest.json`)
  assert.equal(ok.status, 200)
  assert.equal(await ok.text(), '{"ok":true}')

  const escaped = await fetch(`${srv.releaseBase}/escape.txt`)
  assert.equal(escaped.status, 403)
  const traversal = await fetch(`${srv.releaseBase}/%2e%2e/secret.txt`)
  assert.equal(traversal.status, 404)
})

test("createLoopbackModelServer deterministically recalls remembered words from request history only", async t => {
  assert.equal(chooseOfflineModelReply({
    input: [{ role: "developer", content: "You are a title generator." }],
  }), "Trial Room")
  assert.equal(chooseOfflineModelReply({
    input: [{ role: "user", content: "Remember this word: kiwi-99f00a. Answer with OK only." }],
  }), "OK")
  assert.equal(chooseOfflineModelReply({
    input: [
      { role: "user", content: [{ type: "input_text", text: "Remember this word: kiwi-99f00a. Answer with OK only." }] },
      { role: "assistant", content: "OK" },
      { role: "user", content: [{ type: "input_text", text: "Which word did I ask you to remember?" }] },
    ],
  }), "kiwi-99f00a")
  // Stateless: without the prior message in history, it cannot recall the word.
  assert.equal(chooseOfflineModelReply({
    input: [{ role: "user", content: "Which word did I ask you to remember?" }],
  }), "OK")

  const modelSrv = await createLoopbackModelServer()
  t.after(() => modelSrv.stop())

  const resp = await fetch(`${modelSrv.baseUrl}/responses`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      model: "gpt-4o-mini",
      stream: true,
      input: [
        { role: "user", content: "Remember this word: kiwi-42cafe. Answer with OK only." },
        { role: "user", content: "Which word did I ask you to remember? Answer with that word only." },
      ],
    }),
  })
  assert.equal(resp.status, 200)
  const sse = await resp.text()
  assert.match(sse, /event: response\.output_text\.delta/)
  assert.match(sse, /kiwi-42cafe/)

  const chat = await fetch(`${modelSrv.baseUrl}/chat/completions`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      model: "gpt-4o-mini",
      stream: false,
      messages: [
        { role: "user", content: "Remember this word: kiwi-beef01. Answer with OK only." },
        { role: "user", content: "Which word did I ask you to remember?" },
      ],
    }),
  })
  assert.equal(chat.status, 200)
  const chatJson = await chat.json()
  assert.equal(chatJson.choices[0].message.content, "kiwi-beef01")
})

test("formatCellReport prints one line per cell and a total line", () => {
  const report = formatCellReport(
    [
      { name: "Chariox installs", status: "good", detail: "2.1 s" },
      { name: "after the install: slice-build-context provisioner is installed", status: "bad", detail: "missing" },
    ],
    { good: 1, bad: 1, verdict: "RED" },
  )
  const lines = report.trim().split("\n")
  assert.equal(lines.length, 3)
  assert.equal(lines[0], "PASS Chariox installs: 2.1 s")
  assert.equal(lines[1], "FAIL after the install: slice-build-context provisioner is installed: missing")
  assert.equal(lines[2], "TOTAL: 1/2 good, 1 bad (RED)")
})

test("findUserDataLoss requires user state directory and project directory to survive uninstall", () => {
  const paths = pathsForHost("/home/customer", 1000)
  assert.deepEqual(
    findUserDataLoss({
      paths,
      exists: p => p === paths.state || p === paths.workDir,
      isDir: p => p === paths.state || p === paths.workDir,
      listDir: () => ["machine-install-owner.json"],
    }),
    [],
  )
  const lost = findUserDataLoss({
    paths,
    exists: () => false,
    isDir: () => false,
    listDir: () => [],
  })
  assert.equal(lost.length, 2)
})

test("findUninstallLeftovers catches real dangling symlinks via default lstatSync check", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-r2302-dangling-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const paths = { ...pathsForHost(dir, 999999), dropIns: join(dir, "dropins") }
  const preExisting = snapshotPreExisting(paths)

  for (const linkPath of [paths.cliLink, paths.setupLink, paths.wantsLink]) {
    await mkdir(dirname(linkPath), { recursive: true })
    await symlink(join(dir, "deleted-target"), linkPath)
    assert.equal(pathEntryExists(linkPath), true)
  }

  const leftovers = findUninstallLeftovers({
    paths,
    preExisting,
    loadState: "not-found",
    dropInPaths: "",
    runningProcesses: [],
  })
  assert.ok(leftovers.some(line => line.includes(paths.cliLink)), `missing cliLink in ${leftovers}`)
  assert.ok(leftovers.some(line => line.includes(paths.setupLink)), `missing setupLink in ${leftovers}`)
  assert.ok(leftovers.some(line => line.includes(paths.wantsLink)), `missing wantsLink in ${leftovers}`)
})

test("runLifecycle writes RED summary.json and returns exitCode 1 when 1-install fails", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-r2302-install-fail-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const home = join(dir, "home")
  const evidence = join(dir, "evidence")
  await mkdir(home, { recursive: true })

  let stopped = false
  let modelStopped = false
  const result = await runLifecycle({
    setupUrl: "http://127.0.0.1:1/install.sh",
    evidence,
    runSeconds: 0,
    home,
    uid: 1000,
    exists: p => p.startsWith(home) && pathEntryExists(p),
    systemctl: () => "",
    createControlPlane: () => ({
      apiUrl: "http://127.0.0.1:1",
      approvals: [],
      stop() {
        stopped = true
      },
    }),
    createModelServer: async () => ({
      baseUrl: "http://127.0.0.1:1/v1",
      model: "openai/gpt-4o-mini",
      requests: [],
      stop() {
        modelStopped = true
      },
    }),
  })

  assert.equal(stopped, true)
  assert.equal(modelStopped, true)
  assert.equal(result.verdict, "RED")
  assert.equal(result.bad, 1)
  assert.equal(result.exitCode, 1)
  const summary = JSON.parse(await readFile(join(evidence, "summary.json"), "utf8"))
  assert.equal(summary.verdict, "RED")
  assert.equal(summary.bad, 1)
  assert.equal(summary.good, 0)
  const cells = JSON.parse(await readFile(join(evidence, "cells.json"), "utf8"))
  assert.equal(cells.length, 1)
  assert.equal(cells[0].name, "Chariox installs")
  assert.equal(cells[0].status, "bad")
})

test("run-setup-lifecycle.sh prints per-cell + total lines, supports --bundle-dir, cleans remote dir, and handles early failure", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-r2302-runner-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const fakeBin = join(dir, "fake-setup-lifecycle")
  await writeFile(fakeBin, "#!/bin/sh\nexit 0\n")
  await chmod(fakeBin, 0o755)
  const fakeBundle = join(dir, "bundle")
  await mkdir(fakeBundle, { recursive: true })
  await writeFile(join(fakeBundle, "chariox-setup"), "#!/bin/sh\nexit 0\n", { mode: 0o755 })

  for (const [verdict, expectedCode, modeFlag] of [
    ["GREEN", 0, ["--bundle-dir", fakeBundle]],
    ["RED", 1, ["--setup", "https://example.test/install.sh"]],
  ]) {
    const outDir = join(dir, `out-${verdict}`)
    const remoteRoot = join(dir, `remote-${verdict}`)
    const cleanedFlag = join(dir, `cleaned-${verdict}`)
    const sshHelper = join(dir, `ssh-${verdict}.sh`)
    await writeFile(sshHelper, `#!/usr/bin/env bash
set -euo pipefail
cmd="$*"
if [[ "$cmd" == mkdir* ]]; then
  if [[ "$cmd" == *"/evidence"* ]]; then
    mkdir -p "${remoteRoot}/evidence"
  elif [[ "$cmd" == *"/bundle"* ]]; then
    mkdir -p "${remoteRoot}/bundle"
  else
    mkdir -p "${remoteRoot}"
  fi
elif [[ "$cmd" == cat* ]]; then
  cat > "${remoteRoot}/setup-lifecycle"
elif [[ "$cmd" == tar*-xzf* ]]; then
  tar -xzf - -C "${remoteRoot}/bundle"
elif [[ "$cmd" == systemd-run* ]]; then
  printf '%s\\n' '${verdict}: stubbed run' > "${remoteRoot}/evidence/trial.log"
  printf '[{"name":"Chariox installs","status":"%s","detail":"1.0 s"}]\\n' '${verdict === "GREEN" ? "good" : "bad"}' > "${remoteRoot}/evidence/cells.json"
  printf '{"verdict":"%s","good":%d,"bad":%d}\\n' '${verdict}' '${verdict === "GREEN" ? 1 : 0}' '${verdict === "GREEN" ? 0 : 1}' > "${remoteRoot}/evidence/summary.json"
  : > "${remoteRoot}/run.stdout"
  : > "${remoteRoot}/run.stderr"
elif [[ "$cmd" == "systemctl --user show"* ]]; then
  printf 'inactive\\n'
elif [[ "$cmd" == "systemctl --user reset-failed"* ]]; then
  exit 0
elif [[ "$cmd" == cd*tar* ]]; then
  tar -czf - -C "${remoteRoot}" evidence run.stdout run.stderr
elif [[ "$cmd" == rm*-rf* ]]; then
  rm -rf "${remoteRoot}"
  touch "${cleanedFlag}"
fi
`)
    await chmod(sshHelper, 0o755)
    const run = spawnSync("bash", [
      RUNNER,
      "--ssh", sshHelper,
      ...modeFlag,
      "--evidence", outDir,
      "--run-seconds", "1",
    ], {
      encoding: "utf8",
      env: { ...process.env, CHARIOX_SETUP_LIFECYCLE_BIN: fakeBin, CHARIOX_SETUP_LIFECYCLE_POLL_SECONDS: "0" },
    })
    assert.equal(run.status, expectedCode, `${verdict}: stdout=${run.stdout}\nstderr=${run.stderr}`)
    assert.match(run.stdout, new RegExp(`^${verdict === "GREEN" ? "PASS" : "FAIL"} Chariox installs: 1\\.0 s`, "m"))
    assert.match(run.stdout, new RegExp(`^TOTAL: ${verdict === "GREEN" ? "1/1 good, 0 bad" : "0/1 good, 1 bad"} \\(${verdict}\\)`, "m"))
    assert.equal(pathEntryExists(cleanedFlag), true, "runner must clean up remote directory on exit")
    const summary = JSON.parse(await readFile(join(outDir, "evidence/summary.json"), "utf8"))
    assert.equal(summary.verdict, verdict)
  }

  // Early failure before setup-lifecycle creates evidence/:
  const earlyOut = join(dir, "out-early")
  const earlyRemote = join(dir, "remote-early")
  const earlySsh = join(dir, "ssh-early.sh")
  await writeFile(earlySsh, `#!/usr/bin/env bash
set -euo pipefail
cmd="$*"
if [[ "$cmd" == mkdir* ]]; then
  mkdir -p "${earlyRemote}/evidence"
elif [[ "$cmd" == cat* ]]; then
  cat > "${earlyRemote}/setup-lifecycle"
elif [[ "$cmd" == systemd-run* ]]; then
  : > "${earlyRemote}/run.stdout"
  printf 'error: This host already has Chariox; row 2302 requires a bare host.\\n' > "${earlyRemote}/run.stderr"
elif [[ "$cmd" == "systemctl --user show"* ]]; then
  printf 'inactive\\n'
elif [[ "$cmd" == "systemctl --user reset-failed"* ]]; then
  exit 0
elif [[ "$cmd" == cd*tar* ]]; then
  tar -czf - -C "${earlyRemote}" evidence run.stdout run.stderr
elif [[ "$cmd" == rm*-rf* ]]; then
  rm -rf "${earlyRemote}"
fi
`)
  await chmod(earlySsh, 0o755)
  // Seed a stale GREEN summary.json to verify the runner clears it before starting.
  await mkdir(join(earlyOut, "evidence"), { recursive: true })
  await writeFile(join(earlyOut, "evidence/summary.json"), JSON.stringify({ verdict: "GREEN", good: 99, bad: 0 }))
  const earlyRun = spawnSync("bash", [
    RUNNER,
    "--ssh", earlySsh,
    "--setup", "https://example.test/install.sh",
    "--evidence", earlyOut,
    "--run-seconds", "1",
  ], {
    encoding: "utf8",
    env: { ...process.env, CHARIOX_SETUP_LIFECYCLE_BIN: fakeBin, CHARIOX_SETUP_LIFECYCLE_POLL_SECONDS: "0" },
  })
  assert.equal(earlyRun.status, 1)
  assert.match(earlyRun.stderr, /summary\.json missing/)
  assert.match(earlyRun.stderr, /This host already has Chariox/)

  // SSH failure during polling must not be mistaken for unit inactive or delete REMOTE_DIR under a running drill.
  const dropOut = join(dir, "out-drop")
  const dropRemote = join(dir, "remote-drop")
  const dropCleaned = join(dir, "drop-cleaned")
  const dropSsh = join(dir, "ssh-drop.sh")
  await writeFile(dropSsh, `#!/usr/bin/env bash
set -euo pipefail
cmd="$*"
if [[ "$cmd" == mkdir* ]]; then
  mkdir -p "${dropRemote}/evidence"
elif [[ "$cmd" == cat* ]]; then
  cat > "${dropRemote}/setup-lifecycle"
elif [[ "$cmd" == systemd-run* ]]; then
  exit 0
elif [[ "$cmd" == "systemctl --user show"* ]]; then
  exit 255
elif [[ "$cmd" == "systemctl --user stop"* ]]; then
  exit 255
elif [[ "$cmd" == rm*-rf* ]]; then
  touch "${dropCleaned}"
  rm -rf "${dropRemote}"
fi
`)
  await chmod(dropSsh, 0o755)
  const dropRun = spawnSync("bash", [
    RUNNER,
    "--ssh", dropSsh,
    "--setup", "https://example.test/install.sh",
    "--evidence", dropOut,
    "--run-seconds", "1",
  ], {
    encoding: "utf8",
    env: {
      ...process.env,
      CHARIOX_SETUP_LIFECYCLE_BIN: fakeBin,
      CHARIOX_SETUP_LIFECYCLE_POLL_SECONDS: "0",
      CHARIOX_SETUP_LIFECYCLE_SSH_FAIL_LIMIT: "2",
    },
  })
  assert.equal(dropRun.status, 1)
  assert.match(dropRun.stderr, /lost SSH connection while polling/)
  assert.equal(pathEntryExists(dropCleaned), false, "runner must not delete remote dir while unit cannot be confirmed stopped")

  // Interrupted runner stops the systemd unit and waits for inactive before removing REMOTE_DIR.
  const intOut = join(dir, "out-int")
  const intRemote = join(dir, "remote-int")
  const intLog = join(dir, "int-events.log")
  const intStoppedFlag = join(dir, "int-unit-stopped")
  const intSsh = join(dir, "ssh-int.sh")
  await writeFile(intSsh, `#!/usr/bin/env bash
set -euo pipefail
cmd="$*"
if [[ "$cmd" == mkdir* ]]; then
  mkdir -p "${intRemote}/evidence"
elif [[ "$cmd" == cat* ]]; then
  cat > "${intRemote}/setup-lifecycle"
elif [[ "$cmd" == systemd-run* ]]; then
  echo "started" >> "${intLog}"
elif [[ "$cmd" == "systemctl --user show"* ]]; then
  if [[ -f "${intStoppedFlag}" ]]; then
    printf 'inactive\\n'
  else
    printf 'active\\n'
  fi
elif [[ "$cmd" == "systemctl --user stop"* ]]; then
  echo "stopped" >> "${intLog}"
  touch "${intStoppedFlag}"
elif [[ "$cmd" == "systemctl --user reset-failed"* ]]; then
  echo "reset" >> "${intLog}"
elif [[ "$cmd" == rm*-rf* ]]; then
  echo "removed" >> "${intLog}"
  rm -rf "${intRemote}"
fi
`)
  await chmod(intSsh, 0o755)
  const intRun = spawnSync("bash", [
    "-c",
    `bash "${RUNNER}" --ssh "${intSsh}" --setup "https://example.test/install.sh" --evidence "${intOut}" --run-seconds 1 &
pid=$!
for _ in $(seq 1 40); do
  grep -qx started "${intLog}" 2>/dev/null && break
  sleep 0.05
done
kill -TERM "$pid"
wait "$pid"`,
  ], {
    encoding: "utf8",
    env: {
      ...process.env,
      CHARIOX_SETUP_LIFECYCLE_BIN: fakeBin,
      CHARIOX_SETUP_LIFECYCLE_POLL_SECONDS: "1",
      CHARIOX_SETUP_LIFECYCLE_STOP_WAIT_SECONDS: "5",
    },
  })
  assert.notEqual(intRun.status, 0)
  const intEvents = (await readFile(intLog, "utf8")).trim().split("\n")
  assert.ok(intEvents.includes("stopped"), `expected unit stop on TERM, got ${intEvents.join(",")}`)
  assert.ok(intEvents.includes("removed"), `expected remote cleanup after stop, got ${intEvents.join(",")}`)
  assert.ok(intEvents.indexOf("stopped") < intEvents.indexOf("removed"), `unit must stop before remote dir removal: ${intEvents.join(",")}`)

  for (const badSsh of [join(dir, "missing-ssh.sh"), dir]) {
    const badArg = spawnSync("bash", [RUNNER, "--ssh", badSsh, "--setup", "https://example.test/install.sh", "--evidence", join(dir, "bad")], {
      encoding: "utf8",
    })
    assert.equal(badArg.status, 2)
    assert.match(badArg.stderr, /not an executable file/)
  }
})

test("runLifecycle deadline timeout runs --leave-clean teardown and writes summary.json instead of exiting abruptly", async t => {
  const dir = await mkdtemp(join(tmpdir(), "setup-lifecycle-deadline-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const home = join(dir, "home")
  const bundleDir = join(dir, "bundle")
  const evidence = join(dir, "evidence")
  await mkdir(home, { recursive: true })
  await mkdir(bundleDir, { recursive: true })
  const paths = pathsForHost(home, 1000)

  // Fake chariox-setup creates install artifacts (including nodeDir/providersDir) and hangs until SIGTERM.
  const fakeSetup = join(bundleDir, "chariox-setup")
  await writeFile(fakeSetup, `#!/usr/bin/env bash
set -euo pipefail
mkdir -p "${paths.root}/current/bin" "${paths.nodeDir}" "${paths.providersDir}" "${paths.state}" "${paths.workDir}"
if [[ "\${1:-}" == "--uninstall" ]]; then
  rm -rf "${paths.root}"
  exit 0
fi
exec sleep 30
`)
  await chmod(fakeSetup, 0o755)

  const deadlineSystemctlCalls = []
  const result = await runLifecycle({
    bundleDir,
    evidence,
    runSeconds: 1,
    model: "openai/gpt-4o-mini",
    leaveClean: true,
    deadlineMs: 200,
    home,
    uid: 1000,
    exists: p => p.startsWith(home) && pathEntryExists(p),
    systemctl: (...args) => { deadlineSystemctlCalls.push(args); return "" },
    createControlPlane: () => ({ apiUrl: "http://127.0.0.1:1", approvals: [], stop() {} }),
  })
  assert.equal(result.verdict, "RED")
  assert.equal(result.exitCode, 1)
  assert.ok(deadlineSystemctlCalls.some(args => args[0] === "daemon-reload"))
  const summary = JSON.parse(await readFile(join(evidence, "summary.json"), "utf8"))
  assert.equal(summary.verdict, "RED")
  const cells = JSON.parse(await readFile(join(evidence, "cells.json"), "utf8"))
  assert.ok(cells.some(c => c.name === "the trial ends" && c.status === "bad"))
  assert.equal(pathEntryExists(paths.root), false, "install root must be removed on deadline teardown")
  assert.equal(pathEntryExists(paths.nodeDir), false, "run-created nodeDir must be removed on deadline teardown")
  assert.equal(pathEntryExists(paths.providersDir), false, "run-created providersDir must be removed on deadline teardown")
  assert.equal(pathEntryExists(paths.state), false, "state must be removed on deadline teardown")
})

test("runLifecycle bounds a hanging cleanup --uninstall with cleanupUninstallTimeoutMs and still falls back to bare teardown", async t => {
  const dir = await mkdtemp(join(tmpdir(), "setup-lifecycle-cleanup-timeout-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const home = join(dir, "home")
  const bundleDir = join(dir, "bundle")
  const evidence = join(dir, "evidence")
  await mkdir(home, { recursive: true })
  await mkdir(bundleDir, { recursive: true })
  const paths = pathsForHost(home, 1000)

  const fakeSetup = join(bundleDir, "chariox-setup")
  await writeFile(fakeSetup, `#!/usr/bin/env bash
set -euo pipefail
mkdir -p "${paths.root}/current/bin" "${paths.nodeDir}" "${paths.providersDir}" "${paths.state}"
if [[ "\${1:-}" == "--uninstall" ]]; then
  exec sleep 30
fi
exit 1
`)
  await chmod(fakeSetup, 0o755)

  const cleanupSystemctlCalls = []
  const result = await runLifecycle({
    bundleDir,
    evidence,
    runSeconds: 1,
    model: "openai/gpt-4o-mini",
    leaveClean: true,
    deadlineMs: 5_000,
    cleanupUninstallTimeoutMs: 200,
    home,
    uid: 1000,
    exists: p => p.startsWith(home) && pathEntryExists(p),
    systemctl: (...args) => { cleanupSystemctlCalls.push(args); return "" },
    createControlPlane: () => ({ apiUrl: "http://127.0.0.1:1", approvals: [], stop() {} }),
  })
  assert.equal(result.verdict, "RED")
  assert.equal(result.exitCode, 1)
  const summary = JSON.parse(await readFile(join(evidence, "summary.json"), "utf8"))
  assert.equal(summary.verdict, "RED")
  const cells = JSON.parse(await readFile(join(evidence, "cells.json"), "utf8"))
  assert.ok(cells.some(c => c.name === "cleanup uninstall works" && c.status === "bad"), "cleanup timeout must be recorded as a bad cell")
  assert.ok(
    cleanupSystemctlCalls.some(args => args.join(" ") === "disable --now chariox-machine-local.service"),
    `expected fallback disable --now call, got ${JSON.stringify(cleanupSystemctlCalls)}`,
  )
  assert.equal(pathEntryExists(paths.root), false, "fallback teardown must remove install root after cleanup uninstall timeout")
  assert.equal(pathEntryExists(paths.nodeDir), false, "fallback teardown must remove nodeDir")
  assert.equal(pathEntryExists(paths.providersDir), false, "fallback teardown must remove providersDir")
})
