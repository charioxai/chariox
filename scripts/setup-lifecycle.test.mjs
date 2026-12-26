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
  findUninstallLeftovers,
  findUserDataLoss,
  parseArgs,
  pathEntryExists,
  pathsForHost,
  runLifecycle,
  snapshotPreExisting,
} from "./drills/setup-lifecycle.mjs"

const RUNNER = fileURLToPath(new URL("./drills/run-setup-lifecycle.sh", import.meta.url))

test("parseArgs validates required flags, URL scheme, and run-seconds", () => {
  assert.deepEqual(parseArgs(["--help"]), { help: true })
  assert.deepEqual(parseArgs(["--setup", "https://example.test/install.sh", "--evidence", "/tmp/ev"]), {
    help: false,
    setupUrl: "https://example.test/install.sh",
    evidence: "/tmp/ev",
    runSeconds: DEFAULT_RUN_SECONDS,
  })
  assert.equal(
    parseArgs(["--setup", "https://example.test/install.sh", "--evidence", "/tmp/ev", "--run-seconds", "60"]).runSeconds,
    60,
  )
  assert.throws(() => parseArgs(["--evidence", "/tmp/ev"]), /--setup is required/)
  assert.throws(() => parseArgs(["--setup", "https://example.test/install.sh"]), /--evidence is required/)
  assert.throws(() => parseArgs(["--setup", "file:///tmp/install.sh", "--evidence", "/tmp/ev"]), /http:\/\/ or https:\/\//)
  assert.throws(() => parseArgs(["--setup", "https://example.test/install.sh", "--evidence", "/tmp/ev", "--run-seconds", "-5"]), /non-negative/)
  assert.throws(() => parseArgs(["--unknown", "1"]), /Invalid argument/)
})

test("assertBareHost refuses root and hosts that already have Chariox installed", () => {
  assert.throws(() => assertBareHost({ uid: 0, home: "/root", exists: () => false }), /non-root user/)
  const paths = pathsForHost("/home/customer", 1000)
  assert.throws(
    () => assertBareHost({ uid: 1000, home: "/home/customer", exists: p => p === paths.root }),
    /already has Chariox/,
  )
  assert.throws(
    () => assertBareHost({ uid: 1000, home: "/home/customer", exists: p => p === paths.state }),
    /already has Chariox/,
  )
  assert.equal(
    assertBareHost({ uid: 1000, home: "/home/customer", exists: () => false }).root,
    paths.root,
  )
})

test("findUninstallLeftovers catches every Chariox artifact, drop-in, Node.js, host file, and lingering process", () => {
  const paths = pathsForHost("/home/customer", 1000)
  const preExisting = snapshotPreExisting(paths, () => false)

  // Clean uninstall: nothing left behind except user data/project.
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

  // Every leftover category must be reported explicitly.
  const present = new Set([
    paths.root,
    paths.lock,
    paths.cliLink,
    paths.setupLink,
    paths.unitFile,
    paths.wantsLink,
    paths.dropIns,
    paths.nodeDir,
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
  assert.ok(leftovers.some(line => line.includes("/etc/apparmor.d/chariox-bwrap")))
  assert.ok(leftovers.some(line => line.includes("/usr/lib/chariox/browser")))
  assert.ok(leftovers.some(line => line.includes("LoadState")))
  assert.ok(leftovers.some(line => line.includes("DropInPaths")))
  assert.ok(leftovers.some(line => line.includes(".setup-stale")))
  assert.ok(leftovers.some(line => line.includes("lingering Chariox process")))
  assert.ok(leftovers.some(line => line.includes("ps lookup failed: EACCES")))

  // Pre-existing system artifacts are not blamed on Chariox uninstall.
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
  const result = await runLifecycle({
    setupUrl: "http://127.0.0.1:1/install.sh",
    evidence,
    runSeconds: 0,
    home,
    uid: 1000,
    createControlPlane: () => ({
      apiUrl: "http://127.0.0.1:1",
      approvals: [],
      stop() {
        stopped = true
      },
    }),
  })

  assert.equal(stopped, true)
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

test("run-setup-lifecycle.sh returns 0 on GREEN, 1 on RED, and surfaces run.stderr on early failure", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-r2302-runner-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const fakeBin = join(dir, "fake-setup-lifecycle")
  await writeFile(fakeBin, "#!/bin/sh\nexit 0\n")
  await chmod(fakeBin, 0o755)

  for (const [verdict, expectedCode] of [["GREEN", 0], ["RED", 1]]) {
    const outDir = join(dir, `out-${verdict}`)
    const remoteRoot = join(dir, `remote-${verdict}`)
    const sshHelper = join(dir, `ssh-${verdict}.sh`)
    await writeFile(sshHelper, `#!/usr/bin/env bash
set -euo pipefail
cmd="$*"
if [[ "$cmd" == mkdir* ]]; then
  if [[ "$cmd" == *"/evidence"* ]]; then
    mkdir -p "${remoteRoot}/evidence"
  else
    mkdir -p "${remoteRoot}"
  fi
elif [[ "$cmd" == cat* ]]; then
  cat > "${remoteRoot}/setup-lifecycle"
elif [[ "$cmd" == systemd-run* ]]; then
  printf '%s\\n' '${verdict}: stubbed run' > "${remoteRoot}/evidence/trial.log"
  printf '{"verdict":"%s"}\\n' '${verdict}' > "${remoteRoot}/evidence/summary.json"
  : > "${remoteRoot}/run.stdout"
  : > "${remoteRoot}/run.stderr"
elif [[ "$cmd" == systemctl* ]]; then
  exit 1
elif [[ "$cmd" == cd*tar* ]]; then
  tar -czf - -C "${remoteRoot}" evidence run.stdout run.stderr
fi
`)
    await chmod(sshHelper, 0o755)
    const run = spawnSync("bash", [
      RUNNER,
      "--ssh", sshHelper,
      "--setup", "https://example.test/install.sh",
      "--evidence", outDir,
      "--run-seconds", "1",
    ], {
      encoding: "utf8",
      env: { ...process.env, CHARIOX_SETUP_LIFECYCLE_BIN: fakeBin, CHARIOX_SETUP_LIFECYCLE_POLL_SECONDS: "0" },
    })
    assert.equal(run.status, expectedCode, `${verdict}: stdout=${run.stdout}\nstderr=${run.stderr}`)
    assert.match(run.stdout, new RegExp(`^${verdict}: stubbed run`, "m"))
    const summary = JSON.parse(await readFile(join(outDir, "evidence/summary.json"), "utf8"))
    assert.equal(summary.verdict, verdict)
  }

  // Early failure before setup-lifecycle creates evidence/ (e.g. non-bare host refusal):
  // runner must still fetch run.stderr cleanly and report summary.json missing.
  const earlyOut = join(dir, "out-early")
  const earlyRemote = join(dir, "remote-early")
  const earlySsh = join(dir, "ssh-early.sh")
  await writeFile(earlySsh, `#!/usr/bin/env bash
set -euo pipefail
cmd="$*"
if [[ "$cmd" == mkdir* ]]; then
  if [[ "$cmd" == *"/evidence"* ]]; then
    mkdir -p "${earlyRemote}/evidence"
  else
    mkdir -p "${earlyRemote}"
  fi
elif [[ "$cmd" == cat* ]]; then
  cat > "${earlyRemote}/setup-lifecycle"
elif [[ "$cmd" == systemd-run* ]]; then
  : > "${earlyRemote}/run.stdout"
  printf 'error: This host already has Chariox; row 2302 requires a bare host.\\n' > "${earlyRemote}/run.stderr"
elif [[ "$cmd" == systemctl* ]]; then
  exit 1
elif [[ "$cmd" == cd*tar* ]]; then
  tar -czf - -C "${earlyRemote}" evidence run.stdout run.stderr
fi
`)
  await chmod(earlySsh, 0o755)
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

  for (const badSsh of [join(dir, "missing-ssh.sh"), dir]) {
    const badArg = spawnSync("bash", [RUNNER, "--ssh", badSsh, "--setup", "https://example.test/install.sh", "--evidence", join(dir, "bad")], {
      encoding: "utf8",
    })
    assert.equal(badArg.status, 2)
    assert.match(badArg.stderr, /not an executable file/)
  }
})
