// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: installer security/lifecycle regressions, not acceptance.
import assert from "node:assert/strict"
import { createServer } from "node:net"
import { mkdtemp, mkdir, readFile, readdir, rm, symlink, writeFile, copyFile } from "node:fs/promises"
import { join } from "node:path"
import { tmpdir } from "node:os"
import test from "node:test"
import { createFixture } from "./fixture.mjs"
import { runMachine, validateRequest, ensureSystemdUserPersistence, ensureBubblewrap, unitFor } from "./remote.mjs"

const base = process.env.CHARIOX_BYOM_TEST_STATE ?? join(tmpdir(), "chariox-byom-tests")
await mkdir(base, { recursive: true, mode: 0o700 })
async function harness(t, kernelBytes) {
  const dir = await mkdtemp(join(base, "installer-test-")); t.after(() => rm(dir, { recursive: true, force: true }))
  const home = join(dir, "home"), stage = join(dir, "upload"); await mkdir(home); await mkdir(stage)
  const f = await createFixture(dir, kernelBytes)
  for (const [name, p] of [["release.tar.gz", f.archive], ["release-public-pin", f.releasePublicKey], ["builder-public-pin", f.builderPublicKey]]) await copyFile(p, join(stage, name))
  for (const [name, p] of [["extract-release.py", "../../../deploy/runtime-release/extract-release.py"], ["verify-rootfs.mjs", "../../../deploy/runtime-release/verify-rootfs.mjs"]]) await copyFile(new URL(p, import.meta.url), join(stage, name))
  const calls = [], request = { action: "install", installId: "byom-test", port: 55129, releaseDigest: f.releaseDigest }
  const options = { home, stage, servicePersistence: async () => {}, agentConfinement: async () => {}, serviceManager: async args => { calls.push(args); return "LoadState=not-found\nFragmentPath=\nDropInPaths=\nActiveState=inactive\nUnitFileState=disabled\n" } }
  const root = join(home, ".local/share/chariox/machines/byom-test")
  return { dir, home, stage, f, calls, request, options, root }
}
test("MP-07/MP-08/MP-11 start refuses a session-bound user manager before consuming enrollment", async t => {
  const h = await harness(t)
  const port = createServer()
  await new Promise(resolve => port.listen(0, "127.0.0.1", resolve))
  h.request.port = port.address().port
  await new Promise(resolve => port.close(resolve))
  await runMachine(h.request, h.options)
  let enrolled = false
  await assert.rejects(runMachine({ ...h.request, action: "start" }, {
    ...h.options,
    servicePersistence: async () => { throw new Error("Enable lingering for this user") },
    enrollKernel: async () => { enrolled = true; return { userId: "owner", kernelId: "kernel", machineId: "machine", publicKeyThumbprint: "pin" } },
    kernelCommand: async () => ({ connected: true, userId: "owner", kernelId: "kernel", machineId: "machine", publicKeyThumbprint: "pin" }),
  }), /Enable lingering/)
  assert.equal(enrolled, false, "a persistence prerequisite must not consume the one-use code")
  assert.ok(!h.calls.some(args => ["start", "enable"].includes(args[0])))
})
test("MP-07/MP-11 user persistence uses logind's owner operation and verifies its result", async () => {
  for (const initial of [true, false]) {
    let enabled = initial
    const calls = []
    await ensureSystemdUserPersistence(async (program, args) => {
      calls.push([program, args])
      if (args[0] === "show-user") return enabled ? "yes\n" : "no\n"
      enabled = true
    }, 1001)
    assert.equal(calls.length, initial ? 1 : 3)
    assert.ok(calls.every(([program]) => program === "loginctl"))
    if (!initial) assert.deepEqual(calls[1], ["loginctl", ["enable-linger", "1001"]])
  }
  for (const mode of ["denied", "unchanged", "unknown"]) {
    await assert.rejects(ensureSystemdUserPersistence(async (_program, args) => {
      if (args[0] === "enable-linger" && mode === "denied") throw Error("private host diagnostic")
      return mode === "unknown" ? "unknown" : "no"
    }, 1001), /sudo loginctl enable-linger 1001, then retry Setup\. No enrollment code was consumed/)
  }
  await assert.rejects(ensureSystemdUserPersistence(undefined, -1), /cannot identify/)
})
test("Setup adds Bubblewrap as root and names the administrator command otherwise", async () => {
  const host = installed => {
    const calls = []
    const invoke = async (program, args) => {
      calls.push([program, ...args].join(" "))
      if (program === "bwrap" && !installed) throw Error("missing")
      if (program === "apt-get" && args[0] === "install") installed = true
      if (program === "dnf") throw Error("missing")
    }
    return { calls, invoke }
  }
  const ready = host(true)
  await ensureBubblewrap(ready.invoke, 1001)
  assert.deepEqual(ready.calls, ["bwrap --dev-bind / / -- /bin/true"])
  const root = host(false)
  await ensureBubblewrap(root.invoke, 0)
  assert.ok(root.calls.includes("apt-get install -y --no-install-recommends bubblewrap"), root.calls.join("\n"))
  assert.equal(root.calls.at(-1), "bwrap --dev-bind / / -- /bin/true")
  const user = host(false)
  await assert.rejects(ensureBubblewrap(user.invoke, 1001), /sudo apt-get install -y bubblewrap .*No enrollment code was consumed/)
  assert.ok(!user.calls.some(call => call.startsWith("apt-get") || call.startsWith("dnf")))
  await assert.rejects(ensureBubblewrap(async () => { throw Error("refused") }, 0), /could not install it with apt-get or dnf/)
  await assert.rejects(ensureBubblewrap(async (_program, args) => { if (args[0] !== "--version") throw Error("no namespace") }, 1001), /allow unprivileged user namespaces/)
})
test("MP-07 invalid roots/IDs/digests/default port are refused before target work", () => {
  const r = { action: "install", installId: "byom-test", port: 55129, releaseDigest: `sha256:${"a".repeat(64)}` }
  for (const delta of [{ installId: "../md-staging" }, { installId: "x\nExecStart=evil" }, { port: 43118 }, { port: 0 }, { releaseDigest: "latest" }, { root: "/" }]) assert.throws(() => validateRequest({ ...r, ...delta }))
})
test("MP-07/MP-08 verified install preserves staging and state; repetition, stop/remove only own unit", async t => {
  const h = await harness(t)
  const old = join(h.home, ".chariox/dev/md-staging"); await mkdir(old, { recursive: true }); await writeFile(join(old, "sentinel"), "keep")
  const result = await runMachine(h.request, h.options)
  assert.equal(result.status, "installed"); assert.equal(result.enrolled, false)
  assert.equal((await runMachine(h.request, h.options)).status, "installed")
  const ownState = join(h.home, ".chariox/dev/machines/byom-test"); await mkdir(ownState, { recursive: true }); await writeFile(join(ownState, "sentinel"), "state retained")
  const unitPath = join(h.home, ".config/systemd/user/chariox-machine-byom-test.service")
  const unit = await readFile(unitPath, "utf8")
  assert.match(unit, /CHARIOX_KERNEL_PORT=55129/); assert.match(unit, /UnsetEnvironment=CHARIOX_MANAGED_PROVIDER_TOPOLOGY/)
  assert.doesNotMatch(unit, /sudo|bwrap|ProtectHome=|PrivateTmp=/)
  assert.equal((await runMachine({ ...h.request, action: "stop" }, h.options)).status, "stopped")
  assert.equal((await runMachine({ ...h.request, action: "remove" }, h.options)).status, "removed")
  assert.equal(await readFile(join(old, "sentinel"), "utf8"), "keep")
  assert.equal(await readFile(join(ownState, "sentinel"), "utf8"), "state retained")
  assert.ok(h.calls.flat().every(arg => !arg.includes("chariox-md-staging")))
  assert.deepEqual(await readdir(join(h.home, ".local/share/chariox/machines")), [])
})
test("MP-07 tampered archive or untrusted public pin never publishes a service", async t => {
  for (const kind of ["archive", "pin"]) {
    const h = await harness(t)
    await writeFile(join(h.stage, kind === "archive" ? "release.tar.gz" : "release-public-pin"), "untrusted")
    await assert.rejects(runMachine(h.request, h.options), /command failed/)
    assert.deepEqual(await readdir(join(h.home, ".config/systemd/user")), [])
  }
})
test("MP-11 symlink ancestor and foreign service collision are refused", async t => {
  const h = await harness(t)
  await symlink(h.dir, join(h.home, ".local"))
  await assert.rejects(runMachine(h.request, h.options), /without links/)
  await rm(join(h.home, ".local"))
  await mkdir(join(h.home, ".config/systemd/user"), { recursive: true })
  await writeFile(join(h.home, ".config/systemd/user/chariox-machine-byom-test.service"), "foreign")
  await assert.rejects(runMachine(h.request, h.options), /another installation/)
})
test("MP-07 occupied port refuses installation and preserves existing listener", async t => {
  const h = await harness(t), server = createServer()
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve)); t.after(() => new Promise(resolve => server.close(resolve)))
  await assert.rejects(runMachine({ ...h.request, port: server.address().port }, h.options), /already occupied/)
  assert.equal(server.listening, true)
})
test("MP-08 start cannot treat installed as enrolled or relay-ready", async t => {
  const h = await harness(t)
  await assert.rejects(runMachine({ ...h.request, action: "start" }, h.options), /no owned install found|enrollment input required/)
  assert.equal(h.calls.length, 0)
})
test("MP-07 repeat install rejects corruption of an installed signed binary", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  await writeFile(join(h.root, "current/usr/local/bin/chariox-kernel"), "corrupt")
  await assert.rejects(runMachine(h.request, h.options), /command failed|corrupted/)
})
test("MP-11 remove refuses unexpected material in the dedicated release root", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  await writeFile(join(h.root, "operator-owned-sentinel"), "must retain")
  await assert.rejects(runMachine({ ...h.request, action: "remove" }, h.options), /unexpected/)
  assert.equal(await readFile(join(h.root, "operator-owned-sentinel"), "utf8"), "must retain")
})
test("MP-11 state ancestor link cannot point the future service at staging", async t => {
  const h = await harness(t)
  const state = join(h.home, ".chariox/dev")
  await mkdir(join(h.home, ".chariox"))
  await symlink(h.dir, state)
  await assert.rejects(runMachine(h.request, h.options), /without links/)
  assert.ok(!h.calls.some(args => args[0] === "daemon-reload"))
})
test("MP-11 existing unmarked state is never adopted as an install", async t => {
  const h = await harness(t)
  const state = join(h.home, ".chariox/dev/machines/byom-test")
  await mkdir(state, { recursive: true }); await writeFile(join(state, "operator-sentinel"), "keep")
  await assert.rejects(runMachine(h.request, h.options), /state.*another installation|unmarked state/)
  assert.equal(await readFile(join(state, "operator-sentinel"), "utf8"), "keep")
})

test("MP-08/MP-11 start enrolls before service start and projects only bound readiness", async t => {
  const h = await harness(t)
  await runMachine(h.request, h.options)
  const order = []
  const safe = { kernelId: "new-kernel", machineId: "new-machine", userId: "owner", publicKeyThumbprint: "bound-key", connected: true }
  const enrollment = { ticket: "fixture-one-use-secret", apiUrl: "http://127.0.0.1:1", userId: "owner" }
  const result = await runMachine({ ...h.request, action: "start" }, { ...h.options, enrollment,
    kernelCommand: async (args, input) => { order.push(args[0]); if (args[0] === "--owner-managed-enroll-stdin") { assert.deepEqual(input, enrollment); return safe } return safe },
    serviceManager: async (args, capture) => { order.push(args[0]); return h.options.serviceManager(args, capture) },
  })
  assert.ok(order.indexOf("--owner-managed-enroll-stdin") < order.indexOf("enable"))
  assert.equal(result.status, "ready")
  assert.equal(result.kernelId, "new-kernel")
  assert.equal(JSON.stringify(result).includes("fixture-one-use-secret"), false)
})

test("MP-08/MP-11 failed redemption never starts service; relay failure stops only owned service", async t => {
  const h = await harness(t)
  await runMachine(h.request, h.options)
  const request = { ...h.request, action: "start" }
  const enrollment = { ticket: "fixture-one-use-secret", apiUrl: "http://127.0.0.1:1", userId: "owner" }
  await assert.rejects(runMachine(request, { ...h.options, enrollment, kernelCommand: async () => { throw new Error("redemption refused") } }), /redemption refused/)
  assert.equal(h.calls.some(args => args[0] === "enable"), false)
  await assert.rejects(runMachine(request, { ...h.options, enrollment, kernelCommand: async args => ({ kernelId: "kernel", machineId: "machine", userId: "owner", publicKeyThumbprint: "key", connected: args[0] === "--owner-managed-enroll-stdin" }) }), /relay/)
  assert.ok(h.calls.some(args => args[0] === "disable" && args.includes("chariox-machine-byom-test.service")))
})

test("MP-07/MP-11 an occupied companion MCP port fails before install publication", async t => {
  const h = await harness(t)
  const server = createServer(); await new Promise(r => server.listen(0,"127.0.0.1",r))
  t.after(() => new Promise(r => server.close(r)))
  const request = { ...h.request, port: server.address().port - 1 }
  await assert.rejects(runMachine(request, h.options), /already occupied/)
  assert.deepEqual(await readdir(join(h.home,".config/systemd/user")),[])
})

test("MP-07/MP-08 a signed pre-BYOM kernel release cannot publish an install", async t => {
  const h = await harness(t, Buffer.from('#!/bin/sh\nprintf "439\\n"\n'))
  await assert.rejects(runMachine(h.request,h.options), /bootstrap protocol 479/)
  assert.deepEqual(await readdir(join(h.home,".config/systemd/user")),[])
})

test("MP-07/MP-11 repair recreates only a missing marked service, retaining runtime state", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  const unit = join(h.home, ".config/systemd/user/chariox-machine-byom-test.service")
  const previous = await readFile(unit)
  await rm(unit)
  assert.equal((await runMachine({ ...h.request, action: "repair" }, h.options)).status, "installed")
  assert.deepEqual(await readFile(unit), previous)
})
test("MP-07/MP-11 explicit upgrade accepts same release idempotently", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  assert.equal((await runMachine({ ...h.request, action: "upgrade" }, h.options)).status, "installed")
})

test("MP-08/MP-11 inspection recognizes published signed installs and refuses changed service ownership", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  assert.equal((await runMachine({ ...h.request, action:"inspect" }, h.options)).status,"installed")
  await writeFile(join(h.home,".config/systemd/user/chariox-machine-byom-test.service"),"foreign edited service")
  await assert.rejects(runMachine({ ...h.request, action:"inspect" }, h.options), /changed/)
})

// MP-07 / MP-08 / MP-11: review round 00:54, fail-first service ownership/recovery cases.
for (const prior of [{ active: true, enabled: true }, { active: true, enabled: false }, { active: false, enabled: true }, { active: false, enabled: false }]) {
  test(`MP-08/MP-11 repeat readiness failure restores active=${prior.active} enabled=${prior.enabled}`, async t => {
    const h = await harness(t); await runMachine(h.request, h.options)
    let active = prior.active, enabled = prior.enabled
    const calls = []
    const serviceManager = async args => {
      calls.push(args)
      if (args[0] === "show") return `LoadState=loaded\nFragmentPath=${join(h.home, ".config/systemd/user/chariox-machine-byom-test.service")}\nDropInPaths=\nActiveState=${active ? "active" : "inactive"}\nUnitFileState=${enabled ? "enabled" : "disabled"}\n`
      if (args[0] === "enable") { enabled = true; if (args.includes("--now")) active = true }
      if (args[0] === "disable") { enabled = false; if (args.includes("--now")) active = false }
      if (args[0] === "start") active = true
      if (args[0] === "stop") active = false
    }
    const enrollment = { ticket: "synthetic-ticket", apiUrl: "http://127.0.0.1:1", userId: "owner" }
    await assert.rejects(runMachine({ ...h.request, action: "start" }, { ...h.options, enrollment, serviceManager,
      kernelCommand: async args => ({ kernelId: "kernel", machineId: "machine", userId: "owner", publicKeyThumbprint: "key", connected: args[0] !== "--owner-managed-ready" }),
    }), /relay-ready/)
    assert.equal(active, prior.active, "pre-existing running work must survive readiness failure")
    assert.equal(enabled, prior.enabled, "existing boot enablement must survive readiness failure")
    if (prior.active && prior.enabled) assert.ok(calls.every(args => args[0] === "show"), "repeat must not mutate existing service")
  })
}

test("MP-07/MP-11 removal retries after unit unlink and reload failure, retaining private state", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  const unit = join(h.home, ".config/systemd/user/chariox-machine-byom-test.service")
  const state = join(h.home, ".chariox/dev/machines/byom-test/sentinel")
  await writeFile(state, "keep private state")
  await assert.rejects(runMachine({ ...h.request, action: "remove" }, { ...h.options, serviceManager: async args => {
    if (args[0] === "daemon-reload") throw new Error("transient reload failure")
    return h.options.serviceManager(args)
  } }), /transient reload failure/)
  await assert.rejects(readFile(unit), { code: "ENOENT" })
  assert.equal((await runMachine({ ...h.request, action: "inspect" }, h.options)).status, "installed", "inspection must retain published ownership through removal")
  await assert.rejects(runMachine(h.request, h.options), /removal.*remove/, "pending removal must not silently revive a kernel")
  assert.equal((await runMachine({ ...h.request, action: "remove" }, h.options)).status, "removed")
  assert.equal(await readFile(state, "utf8"), "keep private state")
  assert.equal((await runMachine({ ...h.request, action: "inspect" }, h.options)).status, "absent")
  assert.equal((await runMachine(h.request, h.options)).status, "installed", "same ID can be installed after completed removal")
})

test("MP-11 interrupted removal still rejects replacement foreign units and active jobs", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  const request = { ...h.request, action: "remove" }
  await assert.rejects(runMachine(request, { ...h.options, serviceManager: async args => {
    if (args[0] === "daemon-reload") throw new Error("interrupted removal")
    return h.options.serviceManager(args)
  } }), /interrupted removal/)
  const unit = join(h.home, ".config/systemd/user/chariox-machine-byom-test.service")
  await writeFile(unit, "foreign replacement")
  await assert.rejects(runMachine(request, h.options), /changed/)
  await rm(unit)
  await assert.rejects(runMachine(request, { ...h.options, serviceManager: async args => {
    if (args[0] === "show") return "LoadState=loaded\nFragmentPath=\nDropInPaths=\nActiveState=active\nUnitFileState=disabled\n"
    return h.options.serviceManager(args)
  } }), /stopped/)
  assert.equal((await readFile(join(h.root, "install.json"))).length > 0, true)
})

test("MP-11 a missing unit without proven removal intent cannot be adopted", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  await rm(join(h.home, ".config/systemd/user/chariox-machine-byom-test.service"))
  await assert.rejects(runMachine({ ...h.request, action: "remove" }, h.options), { code: "ENOENT" })
  await assert.rejects(runMachine({ ...h.request, action: "inspect" }, h.options), { code: "ENOENT" })
  assert.ok((await readFile(join(h.root, "install.json"))).length)
})

test("MP-07 / MP-11 occupied install lock reports its path and guarded recovery without changing ownership", async t => {
  const h = await harness(t)
  const lock = join(h.home, ".local/share/chariox/machines/.byom-test.lock")
  await mkdir(lock, {recursive: true, mode: 0o700})
  await assert.rejects(runMachine(h.request, h.options), error => {
    assert.match(error.message, /another install operation owns this install ID/)
    assert.ok(error.message.includes(lock), "diagnostic identifies the exact lock")
    assert.match(error.message, /no installer.*running/i)
    assert.match(error.message, /empty lock directory.*retry/i)
    return true
  })
  assert.deepEqual(await readdir(lock), [])
  assert.deepEqual(h.calls, [])
})

test("MP-07/MP-08/MP-11 signed ownership predecessor 478 publishes no service, root or binding", async t => {
  const h = await harness(t, Buffer.from('#!/bin/sh\nprintf "478\\n"\n'))
  await assert.rejects(runMachine(h.request,h.options), /bootstrap protocol 479/)
  await assert.rejects(readFile(join(h.root, "install.json")), { code: "ENOENT" })
  await assert.rejects(readFile(join(h.home, ".config/systemd/user/chariox-machine-byom-test.service")), { code: "ENOENT" })
  await assert.rejects(readFile(join(h.home, ".chariox/dev/machines/byom-test/machine-install-owner.json")), { code: "ENOENT" })
  assert.ok(!h.calls.some(args => ["daemon-reload", "enable", "start"].includes(args[0])))
})

test("MP-07/MP-08/MP-11 repair restores the original service after PATH changes", async t => {
  const h = await harness(t); await runMachine(h.request, h.options)
  const unit = join(h.home, ".config/systemd/user/chariox-machine-byom-test.service")
  const original = await readFile(unit)
  const previousPath = process.env.PATH
  try {
    process.env.PATH = `${h.home}/.local/bin:${previousPath}`
    await rm(unit)
    assert.equal((await runMachine({ ...h.request, action: "repair" }, h.options)).status, "installed")
    assert.deepEqual(await readFile(unit), original)
  } finally { process.env.PATH = previousPath }
})
test("both kernel units stop the kernel alone, so that Apps are stopped by it and come back after a restart", async () => {
  const machine = unitFor("/home/u", { installId: "byom-test", port: 55129 }, "/home/u/.local/share/chariox/machines/byom-test")
  const local = await readFile(new URL("../../../deploy/local-linux/chariox-kernel.service", import.meta.url), "utf8")
  for (const unit of [machine, local]) assert.match(unit, /^KillMode=mixed$/m)
})
test("a kernel killed outside a stop systemd asked for is restarted by both kernel units", async () => {
  const machine = unitFor("/home/u", { installId: "byom-test", port: 55129 }, "/home/u/.local/share/chariox/machines/byom-test")
  const local = await readFile(new URL("../../../deploy/local-linux/chariox-kernel.service", import.meta.url), "utf8")
  for (const unit of [machine, local]) {
    assert.match(unit, /^Restart=on-failure$/m)
    // The stop deadline kills the kernel inside a stop systemd asked for: clean, never restarted.
    assert.match(unit, /^SuccessExitStatus=SIGKILL$/m)
    // Any other SIGKILL (the OOM killer, kill -9) must still restart it.
    assert.match(unit, /^RestartForceExitStatus=SIGKILL$/m)
  }
})
