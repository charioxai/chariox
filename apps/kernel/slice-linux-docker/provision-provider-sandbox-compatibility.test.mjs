// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

const provisioner = fileURLToPath(new URL("./provision-linux-docker-slice.sh", import.meta.url))

async function captureDockerCreateArgs({ allowUnconfinedSeccomp, allowProviderSandboxCompatibility }) {
  const root = await mkdtemp(join(tmpdir(), "chariox-provider-sandbox-create-"))
  try {
    const dockerLog = join(root, "docker.jsonl")
    await writeFile(join(root, "docker"), `#!/usr/bin/env node
const { appendFileSync } = require("node:fs");
const args = process.argv.slice(2);
if (args[0] === "info") process.exit(0);
if (args[0] === "container" && args[1] === "inspect") process.exit(1);
if (args[0] === "volume" && args[1] === "inspect") {
  console.error("Error: no such volume: " + args.at(-1));
  process.exit(1);
}
if (args[0] === "volume" && args[1] === "create") process.exit(0);
if (args[0] === "create") {
  appendFileSync(process.env.CHARIOX_TEST_DOCKER_LOG, JSON.stringify(args) + "\\n");
  process.exit(42);
}
throw new Error("unexpected Docker operation: " + JSON.stringify(args));
`, { mode: 0o700 })
    const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
      !name.startsWith("CHARIOX_SLICE_")))
    const result = spawnSync("bash", [provisioner, "start-runtime"], {
      encoding: "utf8",
      timeout: 300_000,
      env: {
        ...environment,
        PATH: `${root}:${environment.PATH}`,
        TMPDIR: root,
        CHARIOX_TEST_DOCKER_LOG: dockerLog,
        CHARIOX_SLICE_NAME: "chariox-provider-sandbox-create-fixture",
        CHARIOX_SLICE_ALLOW_UNCONFINED_SECCOMP: allowUnconfinedSeccomp ? "1" : "0",
        CHARIOX_SLICE_ALLOW_PROVIDER_SANDBOX_COMPATIBILITY:
          allowProviderSandboxCompatibility ? "1" : "0",
      },
    })
    assert.equal(result.status, 42, "the stubbed Docker create should stop the provisioner")
    return JSON.parse((await readFile(dockerLog, "utf8")).trim())
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}

async function runProvisionerWithProbeStatus(probeStatus) {
  const root = await mkdtemp(join(tmpdir(), "chariox-provider-sandbox-probe-"))
  try {
    const dockerLog = join(root, "docker.jsonl")
    await writeFile(join(root, "docker"), `#!/usr/bin/env node
const { appendFileSync } = require("node:fs");
const args = process.argv.slice(2);
appendFileSync(process.env.CHARIOX_TEST_DOCKER_LOG, JSON.stringify(args) + "\\n");
if (args[0] === "info") { console.log("engine-fixture"); process.exit(0); }
if (args[0] === "container" && args[1] === "inspect" && args.includes("-f")) {
  console.log("sha256:fixture");
  process.exit(0);
}
if (args[0] === "container" && args[1] === "inspect") process.exit(0);
if (args[0] === "inspect" && !args.includes("--format") && !args.includes("-f")) {
  console.log(JSON.stringify([{
    Id: "a".repeat(64), Image: "fixture-image", Created: "fixture-created",
    State: { Running: true, Paused: false, Restarting: false, Status: "running", Pid: 123, StartedAt: "fixture-started", FinishedAt: "" },
    HostConfig: { PidMode: "" }, Config: { Env: ["HOME=/home/slice"], Labels: {
      "io.chariox.slice.id": process.env.CHARIOX_SLICE_ID,
      "io.chariox.slice.owner-kernel-id": process.env.CHARIOX_SLICE_OWNER_KERNEL_ID,
      "io.chariox.slice.owner-machine-id": process.env.CHARIOX_SLICE_OWNER_MACHINE_ID,
    } },
  }]));
  process.exit(0);
}
if (args[0] === "inspect") {
  const format = args[args.indexOf("--format") + 1] || args[args.indexOf("-f") + 1] || "";
  console.log(format.includes("HostConfig.Ulimits") ? "8192:8192" : "true");
  process.exit(0);
}
if (args[0] === "image" && args[1] === "inspect") { console.log("sha256:fixture"); process.exit(0); }
if (args[0] === "cp") process.exit(0);
if (args[0] === "update") process.exit(0);
if (args[0] === "exec" && args.includes("python3")) {
  console.log(JSON.stringify({ disposition: "clear", profileProcessCount: 0 }));
  process.exit(0);
}
if (args[0] === "exec" && args.includes("bwrap")) process.exit(${probeStatus});
if (args[0] === "exec") process.exit(0);
throw new Error("unexpected Docker operation: " + JSON.stringify(args));
`, { mode: 0o700 })

    const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
      !name.startsWith("CHARIOX_SLICE_")))
    const result = spawnSync("bash", [provisioner, "start-runtime"], {
      encoding: "utf8",
      timeout: 300_000,
      env: {
        ...environment,
        PATH: `${root}:${environment.PATH}`,
        TMPDIR: root,
        CHARIOX_TEST_DOCKER_LOG: dockerLog,
        CHARIOX_SLICE_NAME: "chariox-provider-sandbox-fixture",
        CHARIOX_SLICE_ID: "slice-fixture",
        CHARIOX_SLICE_OWNER_KERNEL_ID: "kernel-fixture",
        CHARIOX_SLICE_OWNER_MACHINE_ID: "machine-fixture",
        CHARIOX_SLICE_ALLOW_PROVIDER_SANDBOX_COMPATIBILITY: "1",
      },
    })

    const calls = (await readFile(dockerLog, "utf8")).trim().split("\n").map(JSON.parse)
    const probe = calls.find((args) => args[0] === "exec" && args.includes("bwrap"))
    assert.ok(probe)
    const runtimeStarted = calls.some((args) => args.at(-1) === "/opt/chariox-slice/start-runtime.sh")
    return { result, probe, runtimeStarted }
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}

test("provider sandbox compatibility fails before runtime startup when its isolation probe fails", async () => {
  const { result, probe, runtimeStarted } = await runProvisionerWithProbeStatus(41)
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /provider sandbox compatibility probe failed with status 41; the selected Docker security boundary/)
  assert.ok(probe.includes("setpriv"))
  assert.ok(probe.includes("--no-new-privs"))
  assert.ok(probe.includes("--unshare-user"))
  assert.ok(probe.includes("--disable-userns"), "probe must exercise the provider launch namespace restriction")
  assert.ok(probe.includes("--cap-drop"), "probe must exercise provider capability dropping")
  assert.ok(probe.includes("--ro-bind"))
  // docker exec's starter exits at once; with this option the kernel then kills bwrap at random.
  assert.ok(!probe.includes("--die-with-parent"), "probe must not depend on docker exec's short-lived starter")
  assert.equal(runtimeStarted, false, "the worker runtime must not start after a failed isolation probe")
})

test("a killed or slow isolation probe does not blame the Docker security boundary", async () => {
  for (const [status, reason] of [[137, /stopped by signal 9 before it finished/], [124, /did not finish within 30 seconds/]]) {
    const { result, runtimeStarted } = await runProvisionerWithProbeStatus(status)
    assert.notEqual(result.status, 0)
    assert.match(result.stderr, reason)
    assert.doesNotMatch(result.stderr, /security boundary/)
    assert.equal(runtimeStarted, false)
  }
})

test("provider sandbox compatibility has a separate explicit Docker security grant", async () => {
  const legacyArgs = await captureDockerCreateArgs({
    allowUnconfinedSeccomp: true,
    allowProviderSandboxCompatibility: false,
  })
  assert.ok(legacyArgs.includes("seccomp=unconfined"))
  assert.equal(legacyArgs.some((arg) => arg.startsWith("apparmor=")), false)
  assert.equal(legacyArgs.includes("systempaths=unconfined"), false)

  const compatibilityArgs = await captureDockerCreateArgs({
    allowUnconfinedSeccomp: false,
    allowProviderSandboxCompatibility: true,
  })
  assert.ok(compatibilityArgs.includes("seccomp=unconfined"))
  assert.ok(compatibilityArgs.includes("apparmor=unconfined"))
  assert.ok(compatibilityArgs.includes("systempaths=unconfined"))
})
