// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: target-side per-user installation. Enrollment is a separate gate.
import { spawn } from "node:child_process"
import { createHash } from "node:crypto"
import { lstat, mkdir, mkdtemp, readFile, readdir, readlink, realpath, rename, rm, rmdir, symlink, writeFile } from "node:fs/promises"
import { createServer } from "node:net"
import { userInfo } from "node:os"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

import { prepareHost } from "./host.mjs"
import { requireUnlocked, takeLock } from "./lock.mjs"
import { finishCutUpdate, ownLeftover, recoverUpgrade, releaseOfCutUpdate, updateLeftovers, upgradeRelease } from "./upgrade.mjs"

const FORMAT = "chariox.machine-install.v1"
const here = dirname(fileURLToPath(import.meta.url))
const digestOf = bytes => `sha256:${createHash("sha256").update(bytes).digest("hex")}`
const fail = message => { throw new Error(message) }
export function validateRequest(r) {
  if (!r || typeof r !== "object" || Array.isArray(r) || Object.keys(r).some(k => !["action", "installId", "port", "releaseDigest"].includes(k))) fail("invalid install request")
  if (!["install", "start", "stop", "remove", "upgrade", "repair", "inspect", "preflight"].includes(r.action)) fail("invalid install action")
  if (!/^[a-z][a-z0-9-]{0,47}$/.test(r.installId ?? "")) fail("install ID must be 1-48 lowercase letters, digits or hyphens")
  if (!Number.isInteger(r.port) || r.port < 1024 || r.port > 65534 || [43117, 43118, 43119, 43120].includes(r.port)) fail("choose a distinct unprivileged loopback port, other than the ordinary 43118 default")
  if (!/^sha256:[a-f0-9]{64}$/.test(r.releaseDigest ?? "")) fail("a pinned signed release digest is required")
}
async function metadata(path) {
  return lstat(path).catch(e => e.code === "ENOENT" ? null : Promise.reject(e))
}
async function directory(path, create) {
  let m = await metadata(path)
  if (!m && create) {
    try { await mkdir(path, { mode: 0o700 }) } catch (error) { if (error.code !== "EEXIST") throw error }
    m = await lstat(path)
  }
  if (!m || !m.isDirectory() || m.isSymbolicLink() || m.uid !== process.getuid() || (m.mode & 0o022)) fail("install path must be a user-owned directory without links or shared write access")
}
export async function tree(home, relative, create = true) {
  let p = home
  for (const part of relative.split("/")) { p = join(p, part); await directory(p, create) }
  return p
}
export async function existingTree(home, relative) {
  let p = home
  for (const part of relative.split("/")) {
    p = join(p, part)
    if (!await metadata(p)) return null
    await directory(p, false)
  }
  return p
}
export async function regular(path, max = 65536) {
  const m = await lstat(path)
  if (!m.isFile() || m.isSymbolicLink() || m.uid !== process.getuid() || (m.mode & 0o022) || m.size > max) fail("install control file must be a bounded user-owned regular file")
  return readFile(path)
}
export async function command(program, args, capture = false, input, env = process.env) {
  const child = spawn(program, args, { env, stdio: [input ? "pipe" : "ignore", capture ? "pipe" : "ignore", "ignore"] })
  if (input) { child.stdin.on("error", () => {}); child.stdin.end(JSON.stringify(input)) }
  let out = "", failure
  const stop = () => {
    if (child.exitCode !== null || child.signalCode !== null) return
    if (!Number.isSafeInteger(child.pid) || child.pid <= 1) fail("refusing unsafe installer process signal")
    child.kill("SIGKILL")
  }
  if (capture) child.stdout.on("data", chunk => {
    if (out.length + chunk.length > 8192) { failure = new Error("service response exceeded limit"); stop() }
    else out += chunk.toString("utf8")
  })
  const timer = setTimeout(() => { failure = new Error("target install command timed out"); stop() }, 300_000)
  try {
    await new Promise((yes, no) => {
      child.once("error", () => no(new Error("target install prerequisite missing")))
      child.once("close", code => {
        if (code === 0 && !failure) return yes()
        const error = failure ?? new Error("target install command failed")
        if (capture && out && !failure) error.stdout = out
        no(error)
      })
    })
    return out
  } finally { clearTimeout(timer) }
}
// MP-07/MP-08: Setup keeps the kernel as a systemd user service, so the user needs a user manager.
// A login user has one; an exec/su user on a host without lingering does not. This only looks, before
// Setup creates, downloads or enables anything, and says in plain words what is missing and how to fix it.
export async function requireUserManager(invoke = command, uid = process.getuid(), user = userInfo().username, exists = path => lstat(path).then(() => true, () => false)) {
  if (!Number.isSafeInteger(uid) || uid < 0) fail("cannot identify the user service owner")
  // Only the exit status matters. The manager's whole environment can be larger than the capture limit, so it is not captured.
  if (await invoke("systemctl", ["--user", "show-environment"], false).then(() => true, () => false)) return
  const run = `/run/user/${uid}`
  const missing = await exists(run)
    ? `${run} exists, but this shell cannot reach the user manager there (XDG_RUNTIME_DIR is not set to it)`
    : `${user} has no systemd user session (${run} does not exist) and lingering is off`
  fail(`Setup cannot install the Chariox service: ${missing}, so a user service could not run or survive logout. Nothing was changed. Log in through a session that has a user manager (for example an ssh or console login), or ask the host administrator to run "loginctl enable-linger ${user}", then run Setup again.`)
}
function quote(value) {
  if (typeof value !== "string" || /[\x00-\x1f\x7f]/.test(value)) fail("invalid user service environment")
  return `"${value.replaceAll("%", "%%").replaceAll("\\", "\\\\").replaceAll('"', '\\"')}"`
}
// MP-07 / MP-11: an install must not inherit another kernel's state or transport.
export const isolatedKernelEnvironment = ["CHARIOX_MANAGED_PROVIDER_TOPOLOGY", "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", "CHARIOX_CAPABILITY_ISOLATION_ROOT", "CHARIOX_MANAGED_PROVIDER_ISOLATION", "CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE", "CHARIOX_MANAGED_PROVIDER_BWRAP", "CHARIOX_MANAGED_PROVIDER_HOME", "CHARIOX_SLICE_ROOT", "CHARIOX_SLICE_DOCKER_BROKER_SOCKET", "CHARIOX_SLICE_DOCKER_BROKER_FD", "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED", "CHARIOX_RELAY_TOKEN", "CHARIOX_CLOUD_RELAY_CONFIG_JSON", "CHARIOX_CLOUD_RELAY_CONFIG_PATH", "CHARIOX_DAEMON_ID", "CHARIOX_MACHINE_ID", "CHARIOX_DAEMON_ALIAS", "CHARIOX_MACHINE_ALIAS", "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN", "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE", "CHARIOX_LOG_DIR", "CHARIOX_PUBLICATION_CONTROL_STATE_DIR", "CHARIOX_DAEMON_SOCKET", "CHARIOX_SESSION_HISTORY_DIR", "CHARIOX_RELAY_URL", "CHARIOX_MANAGED_SLICE_RELAY_OWNER_PUBLIC_KEY", "CHARIOX_KERNEL_RUNTIME_ROLE", "CHARIOX_REMOTE_LEASE_CAPACITY", "CHARIOX_LEASE_WORKER_HOME_CALLER", "CHARIOX_SLICE_OWNER_MACHINE_ID", "CHARIOX_AEDS_URL", "CHARIOX_EVENT_ENVIRONMENT_ID", "CHARIOX_EVENT_REGISTRY_URL", "CHARIOX_AEGS_MANAGEMENT_TARGETS_FILE", "CHARIOX_AEGS_MANAGEMENT_TARGETS_JSON"]
// The stop deadline's SIGKILL completes a stop systemd asked for (never restarted); any other
// SIGKILL is a failure, restarted (deploy/local-linux/chariox-kernel.service).
// Stop signals the kernel only: its shutdown stops Apps as stopped, so they come back after a
// restart. App programs that systemd ends itself count as failed and stay down.
export function unitFor(home, r, root, kernelPath = "usr/local/bin/chariox-kernel", serviceEnvironment = {}) {
  const additionalEnvironment = Object.entries(serviceEnvironment).map(([key, value]) => `Environment=${quote(`${key}=${value}`)}\n`).join("")
  return `[Unit]\nDescription=Chariox machine ${r.installId}\nStartLimitIntervalSec=300\nStartLimitBurst=5\n\n[Service]\nType=simple\nEnvironment=${quote(`HOME=${home}`)}\nEnvironment=${quote(`CHARIOX_HOME=${home}/.chariox/dev/machines/${r.installId}`)}\nEnvironment=${quote(`PATH=${process.env.PATH}`)}\nEnvironment=CHARIOX_KERNEL_HOST=127.0.0.1\nEnvironment=CHARIOX_KERNEL_PORT=${r.port}\nEnvironment=CHARIOX_MCP_HOST=127.0.0.1\nEnvironment=CHARIOX_MCP_PORT=${r.port + 1}\n${additionalEnvironment}UnsetEnvironment=${isolatedKernelEnvironment.join(" ")}\nExecStart=${quote(`${root}/current/${kernelPath}`)}\nDelegate=yes\nDelegateSubgroup=kernel\nKillMode=mixed\nSuccessExitStatus=SIGKILL\nRestartForceExitStatus=SIGKILL\nMemoryMin=2G\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n`
}
async function verifyImage(image, digest, pins, stage) {
  await command("node", [join(stage, "verify-rootfs.mjs"), image, digest, join(pins, "release-public-pin"), join(pins, "builder-public-pin")])
  // The release verifier hashes every declared artifact; reject additional, unsigned files too.
  const manifest = JSON.parse(await readFile(join(image, "usr/lib/chariox/release-manifest.json")))
  const files = new Set(manifest.artifacts.filter(a => a.name !== "chariox-slice-build-context").map(a => a.path.slice(1)))
  for (const path of ["release-manifest.json", "release-manifest.sig", "release-public-key"]) files.add(`usr/lib/chariox/${path}`)
  const trees = manifest.artifacts.filter(a => ["chariox-builtin-apps", "chariox-slice-build-context", "chariox-slice-image"].includes(a.name)).map(a => a.path.slice(1))
  async function walk(dir, prefix = "") {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      const p = prefix ? `${prefix}/${entry.name}` : entry.name
      if (!(files.has(p) || [...files].some(f => f.startsWith(`${p}/`)) || trees.some(tree => p === tree || p.startsWith(`${tree}/`) || tree.startsWith(`${p}/`)))) fail("unexpected unsigned release material")
      if (entry.isDirectory()) await walk(join(dir, entry.name), p)
    }
  }
  await walk(image)
}
async function portFree(port) {
  const server = createServer()
  await new Promise((yes, no) => {
    server.once("error", () => no(Object.assign(new Error("selected loopback port is already occupied"), { exitCode: 76 })))
    server.listen({ host: "127.0.0.1", port, exclusive: true }, yes)
  })
  await new Promise((yes, no) => server.close(e => e ? no(e) : yes()))
}
function kernelEnvironment(home, stateRelative, r) {
  const env = { ...process.env, HOME: home, CHARIOX_HOME: `${home}/${stateRelative}`, CHARIOX_KERNEL_HOST: "127.0.0.1", CHARIOX_KERNEL_PORT: String(r.port), CHARIOX_MCP_HOST: "127.0.0.1", CHARIOX_MCP_PORT: String(r.port + 1) }
  for (const key of Object.keys(env)) if (key.startsWith("CHARIOX_") && !["CHARIOX_HOME", "CHARIOX_KERNEL_HOST", "CHARIOX_KERNEL_PORT", "CHARIOX_MCP_HOST", "CHARIOX_MCP_PORT"].includes(key)) delete env[key]
  return env
}
// MP-07 / MP-08 / MP-11: service mutations belong only to this invocation.
async function serviceState(serviceManager, service) {
  const info = await serviceManager(["show", service, "--property=ActiveState", "--property=UnitFileState"], true)
  const fields = Object.fromEntries(info.trim().split("\n").map(line => line.split(/=(.*)/s).slice(0, 2)))
  if (!["active", "inactive", "failed"].includes(fields.ActiveState) || !["enabled", "disabled", "not-found", ""].includes(fields.UnitFileState)) fail("cannot prove prior service state")
  return { active: fields.ActiveState === "active", enabled: fields.UnitFileState === "enabled" }
}
// The running kernel raises its own MemoryMin with `systemctl --user set-property --runtime`, and systemd keeps that in this
// one file until the machine restarts. Setup accepts exactly that addition to its service, and no other.
const userControl = () => `/run/user/${process.getuid()}/systemd/user.control`
const ownMemoryMin = (control, service) => join(control, `${service}.d`, "50-MemoryMin.conf")
async function onlyOwnMemoryMin(paths, control, service) {
  if (!paths) return
  const own = ownMemoryMin(control, service)
  const accepted = paths === own && await (async () => {
    await directory(control, false); await directory(dirname(own), false)
    return /^(#[^\n\\]*\n)*\[Service\]\nMemoryMin=\d+\n+$/.test((await regular(own, 4096)).toString())
  })().catch(() => false)
  if (!accepted) fail(`${service} has settings that Setup did not write: ${paths}. Move them away, run "systemctl --user daemon-reload" and start Setup again`)
}
async function removeOwnMemoryMin(control, service) {
  const own = ownMemoryMin(control, service)
  if (!await metadata(own)) return
  await onlyOwnMemoryMin(own, control, service)
  await rm(own)
  await rmdir(dirname(own)).catch(error => { if (error.code !== "ENOTEMPTY") throw error })
}
// A durable removal intent is written only after validating and stopping the owned install.
async function pendingRemoval(root, marker, serviceManager) {
  const path = join(root, "removal.json")
  if (!await metadata(path)) return false
  if (JSON.stringify(JSON.parse(await regular(path))) !== JSON.stringify(marker)) fail("removal identity differs from owned install")
  const state = await serviceState(serviceManager, marker.service)
  if (state.active || state.enabled) fail("pending removal requires an owned stopped, disabled service")
  return true
}
// MP-08 / MP-11: absence is a read-only target fact, never inferred from a connection failure.
async function inspectMachine(r, home, stage, serviceManager, control) {
  const parent = await existingTree(home, ".local/share/chariox/machines")
  if (parent) await requireUnlocked(join(parent, `.${r.installId}.lock`))
  const unitDir = await existingTree(home, ".config/systemd/user")
  const root = parent ? join(parent, r.installId) : null
  const service = `chariox-machine-${r.installId}.service`, unit = unitDir ? join(unitDir, service) : null
  const info = await serviceManager(["show",service,"--property=LoadState","--property=FragmentPath","--property=DropInPaths"],true)
  const fields = Object.fromEntries(info.trim().split("\n").map(line => line.split(/=(.*)/s).slice(0,2)))
  if (!Object.hasOwn(fields,"DropInPaths") || !Object.hasOwn(fields,"FragmentPath")) fail("cannot prove install ownership")
  await onlyOwnMemoryMin(fields.DropInPaths, control, service)
  if (!root || !await metadata(root)) {
    if (fields.LoadState !== "not-found" || fields.FragmentPath || (unit && await metadata(unit))) foreignUnit()
    return { installId:r.installId,status:"absent" }
  }
  await directory(root,false)
  const marker = JSON.parse(await regular(join(root,"install.json")))
  if (marker.format !== FORMAT || marker.installId !== r.installId || marker.port !== r.port || marker.service !== service || marker.releaseDigest !== r.releaseDigest || !unit || (fields.FragmentPath && fields.FragmentPath !== unit)) fail("existing install differs")
  const removing = await pendingRemoval(root, marker, serviceManager)
  if ((!removing || await metadata(unit)) && digestOf(await regular(unit)) !== marker.unitDigest) fail("existing install was changed")
  if (await readlink(join(root,"current")) !== `releases/${r.releaseDigest.slice(7)}`) fail("existing install was changed")
  await directory(join(root,"releases"),false); await directory(join(root,"releases",r.releaseDigest.slice(7)),false)
  await verifyImage(join(root,"releases",r.releaseDigest.slice(7)),r.releaseDigest,root,stage)
  return { installId:r.installId,status:"installed",releaseDigest:r.releaseDigest,enrolled:false }
}
// MP-07/MP-08/MP-11: read-only before the large release upload. Installation
// repeats these checks under its lock so this does not weaken race admission.
function foreignUnit() {
  throw Object.assign(new Error("unit exists without an owned release root; service name belongs to another installation"), { exitCode: 77 })
}
async function portsFree(r) {
  await portFree(r.port)
  try { await portFree(r.port + 1) }
  catch (error) { if (error.exitCode === 76) error.exitCode = 78; throw error }
}
async function preflightMachine(r, home, stage, serviceManager, control) {
  const prior = await inspectMachine(r, home, stage, serviceManager, control)
  if (prior.status === "absent") await portsFree(r)
  return prior
}
// serviceManager and control are test seams, never supplied by serialized requests or environment flags.
export async function runMachine(r, { home = process.env.HOME, stage = here, enrollment, enrollKernel, kernelCommand, releaseAdapter, serviceDefinition, prepareServiceEnvironment, upgradeServiceUnit, hostPreparation = prepareHost, control = userControl(), serviceManager = (args, capture) => command("systemctl", ["--user", ...args], capture) } = {}) {
  validateRequest(r)
  const verify = releaseAdapter?.verify ?? verifyImage
  // What a new release must carry is asked of the chosen one only: an installed release may be older than that part.
  const verifyInstalled = releaseAdapter?.verifyInstalled ?? verify
  const kernelPath = releaseAdapter?.kernelPath ?? "usr/local/bin/chariox-kernel"
  const manifestPath = releaseAdapter?.manifestPath ?? "usr/lib/chariox/release-manifest.json"
  const installing = ["install", "upgrade", "repair"].includes(r.action)
  if (r.action === "start" && !enrollment && !enrollKernel) fail("bounded owner-managed enrollment input required")

  if (!home || !home.startsWith("/") || home === "/" || resolve(home) !== home || await realpath(home) !== home) fail("user HOME must be an absolute canonical non-root directory")
  await directory(home, false)
  if (["inspect", "preflight"].includes(r.action)) {
    if (releaseAdapter || serviceDefinition) fail("inspection requires the original image/service contract")
    return r.action === "preflight" ? preflightMachine(r, home, stage, serviceManager, control) : inspectMachine(r, home, stage, serviceManager, control)
  }
  if (!serviceDefinition && ["start", "upgrade", "repair"].includes(r.action)) {
    await hostPreparation()
  }
  const service = serviceDefinition?.name ?? `chariox-machine-${r.installId}.service`
  const renderUnit = environment => serviceDefinition?.render(home, r, root, kernelPath, environment) ?? unitFor(home, r, root, kernelPath, environment)
  const installParent = await tree(home, ".local/share/chariox/machines", installing)
  const root = join(installParent, r.installId)
  const unitDir = await tree(home, serviceDefinition?.relativeDirectory ?? ".config/systemd/user", installing)
  const unitPath = join(unitDir, service)
  const markerPath = join(root, "install.json")
  const stateRelative = `.chariox/dev/machines/${r.installId}`
  const oldState = await existingTree(home, stateRelative)
  if (oldState) {
    const m = await metadata(join(oldState, "machine-install-owner.json"))
    if (!m) fail("unmarked state belongs to another installation")
    const binding = JSON.parse(await regular(join(oldState, "machine-install-owner.json"), 4096))
    if (binding.format !== FORMAT || binding.installId !== r.installId || binding.port !== r.port || binding.service !== service) fail("kernel state belongs to another installation")
  }
  const lock = join(installParent, `.${r.installId}.lock`)
  await takeLock(lock)
  let scratch
  try {
    const show = async () => Object.fromEntries((await serviceManager(["show", service, "--property=LoadState", "--property=FragmentPath", "--property=DropInPaths"], true)).trim().split("\n").map(line => line.split(/=(.*)/s).slice(0, 2)))
    let fields = await show()
    // A removal cut off before systemd's reload leaves it a setting whose file is already gone.
    if (fields.DropInPaths === ownMemoryMin(control, service) && !await metadata(fields.DropInPaths)) {
      await serviceManager(["daemon-reload"])
      fields = await show()
    }
    if (!["not-found", "loaded"].includes(fields.LoadState) || !Object.hasOwn(fields, "FragmentPath") || !Object.hasOwn(fields, "DropInPaths")) fail("a working systemd --user is required")
    await onlyOwnMemoryMin(fields.DropInPaths, control, service)
    const rootMeta = await metadata(root)
    let marker, removing = false
    if (rootMeta) {
      await directory(root, false)
      const expected = ["builder-public-pin", "current", "install.json", "release-public-pin", "releases"]
      const upgrading = Boolean(await metadata(join(root, "upgrade.json")))
      if (upgrading) expected.push("upgrade.json")
      const leftovers = []
      for (const name of updateLeftovers) if (await metadata(join(root, name)) && (upgrading || await ownLeftover(root, name))) leftovers.push(name)
      expected.push(...leftovers)
      if (await metadata(join(root, "removal.json"))) expected.push("removal.json")
      expected.sort()
      if (JSON.stringify((await readdir(root)).sort()) !== JSON.stringify(expected)) fail("unexpected material in install root; retain it and resolve ownership before uninstall")
      marker = JSON.parse(await regular(markerPath))
      const active = upgrading ? null : await releaseOfCutUpdate(root, marker)
      // These actions take the installed release as it is; their request was made from the note that is out of date.
      if (active && r.releaseDigest === marker.releaseDigest && !["install", "upgrade"].includes(r.action)) r = { ...r, releaseDigest: active }
      if (marker.format !== FORMAT || marker.installId !== r.installId || marker.service !== service || marker.port !== r.port || ((active ?? marker.releaseDigest) !== r.releaseDigest && r.action !== "upgrade")) fail("existing install identity differs; use explicit upgrade rather than replacing it")
      if (fields.FragmentPath && fields.FragmentPath !== unitPath) foreignUnit()
      removing = await pendingRemoval(root, marker, serviceManager)
      if (removing && r.action !== "remove") fail("removal in progress; retry remove before reinstalling")
      let pendingUpgradeUnitDigest = null
      if (await metadata(join(root, "upgrade.json"))) {
        try {
          const journal = JSON.parse(await regular(join(root, "upgrade.json")))
          if (typeof journal?.nextUnitDigest === "string") pendingUpgradeUnitDigest = journal.nextUnitDigest
        } catch { /* recoverUpgrade validates the journal */ }
      }
      const missingUnit = !await metadata(unitPath)
      if (!(missingUnit && (removing || r.action === "repair"))) {
        const actualUnitDigest = digestOf(await regular(unitPath))
        if (actualUnitDigest !== marker.unitDigest && actualUnitDigest !== pendingUpgradeUnitDigest) fail("user service was changed; refusing to control it")
      }
      await directory(join(root, "releases"), false)
      const releases = await readdir(join(root, "releases"))
      if (releases.some(digest => !/^[a-f0-9]{64}$/.test(digest))) fail("unexpected release material")
      marker = await recoverUpgrade({ root, markerPath, marker, r, service, unitPath, stage, verify: verifyInstalled, serviceManager })
      const installed = active ?? marker.releaseDigest
      const current = await lstat(join(root, "current"))
      if (!current.isSymbolicLink() || await readlink(join(root, "current")) !== `releases/${installed.slice(7)}`) fail("active release pointer was changed")
      await directory(join(root, "releases"), false)
      await directory(join(root, "releases", installed.slice(7)), false)
      if (r.action !== "stop") {
        await verifyInstalled(join(root, "releases", installed.slice(7)), installed, root, stage)
        if (active && !removing) marker = await finishCutUpdate({ root, markerPath, marker, digest: active, manifestPath })
        for (const name of leftovers) await rm(join(root, name), { force: true })
      }
      if (!await metadata(unitPath) && r.action === "repair") {
        const unit = marker.unitContent ?? renderUnit()
        if (typeof unit !== "string" || Buffer.byteLength(unit) > 65536) fail("invalid retained service definition")
        if (digestOf(Buffer.from(unit)) !== marker.unitDigest) fail("repair cannot change service policy")
        await writeFile(unitPath, unit, { mode: 0o600, flag: "wx" })
        await serviceManager(["daemon-reload"])
      }
    } else if (await metadata(unitPath) || fields.LoadState !== "not-found" || fields.FragmentPath) {
      foreignUnit()
    }
    if (r.action === "stop" || r.action === "remove") {
      if (!marker) fail("no owned install found")
      if (!removing) await serviceManager(["disable", "--now", service])
      if (r.action === "remove") {
        for (const digest of await readdir(join(root, "releases"))) await verifyInstalled(join(root, "releases", digest), `sha256:${digest}`, root, stage)
        if (!removing) {
          const state = await serviceState(serviceManager, service)
          if (state.active || state.enabled) fail("removal requires an owned stopped, disabled service")
          await writeFile(join(root, "removal.json"), JSON.stringify(marker), { mode: 0o600, flag: "wx" })
        }
        if (await metadata(unitPath)) await rm(unitPath)
        await removeOwnMemoryMin(control, service)
        await serviceManager(["daemon-reload"])
        // This marked root contains release bytes/public pins only; mutable runtime state is separate and retained.
        await rm(root, { recursive: true })
      }
      return { installId: r.installId, status: r.action === "stop" ? "stopped" : "removed", stateRetained: true }
    }
    if (r.action === "start") {
      if (!marker) fail("no owned install found")
      if (!enrollKernel && (!enrollment || Object.keys(enrollment).sort().join(",") !== "apiUrl,ticket,userId" || typeof enrollment.ticket !== "string" || !enrollment.ticket || enrollment.ticket.length > 4096 || typeof enrollment.userId !== "string" || !enrollment.userId)) fail("bounded owner-managed enrollment input required")
      const env = kernelEnvironment(home, stateRelative, r)
      const invoke = kernelCommand ?? (async (args, input) => JSON.parse(await command(join(root, "current", kernelPath), args, true, input, env)))
      const identity = enrollKernel ? await enrollKernel(invoke) : await invoke(["--owner-managed-enroll-stdin"], enrollment)
      if (enrollment) enrollment.ticket = ""
      if (!identity || (enrollment && identity.userId !== enrollment.userId) || !identity.kernelId || !identity.machineId || !identity.publicKeyThumbprint) fail("target enrollment identity does not match the owner")
      const prior = await serviceState(serviceManager, service)
      let enabledHere = false, startedHere = false
      try {
        if (!prior.enabled) { enabledHere = true; await serviceManager(["enable", service]) }
        if (!prior.active) { startedHere = true; await serviceManager(["start", service]) }
        const ready = await invoke(["--owner-managed-ready"])
        if (!ready.connected || ["kernelId", "machineId", "userId", "publicKeyThumbprint"].some(k => ready[k] !== identity[k])) fail("target kernel did not become relay-ready with the enrolled identity")
        return { installId: r.installId, status: "ready", releaseDigest: r.releaseDigest, ...Object.fromEntries(["kernelId", "machineId", "userId", "publicKeyThumbprint"].map(k => [k, identity[k]])), ticketConsumed: identity.ticketConsumed === true, connected: true }
      } catch (error) {
        try { if (startedHere) await serviceManager(["stop", service]) }
        finally { if (enabledHere) await serviceManager(["disable", service]) }
        throw error
      }
    }
    if (marker && (r.action !== "upgrade" || marker.releaseDigest === r.releaseDigest)) return { installId: r.installId, status: "installed", releaseDigest: marker.releaseDigest, enrolled: false }
    if (!marker) await portsFree(r)
    scratch = await mkdtemp(join(installParent, `.${r.installId}.stage-`))
    const image = join(scratch, "image")
    if (releaseAdapter?.extract) await releaseAdapter.extract(image, stage)
    else await command("python3", [join(stage, "extract-release.py"), join(stage, "release.tar.gz"), image])
    // An upgrade trusts the original independent pins; changing keys is not upgrading.
    await verify(image, r.releaseDigest, marker ? root : stage, stage)
    const protocol = (await command(join(image, kernelPath), ["--print-local-daemon-protocol-version"], true)).trim()
    if (!/^\d+$/.test(protocol) || Number(protocol) < 479) fail("chosen release requires owner-managed bootstrap protocol 479 or newer")
    const manifest = JSON.parse(await readFile(join(image, manifestPath)))
    // Keep staging and the exclusive install lock through activation or rollback.
    if (marker) {
      const nextUnit = await upgradeServiceUnit?.(marker)
      return await upgradeRelease({ root, markerPath, marker, r, image, manifest, stage, verify: verifyInstalled, serviceManager, kernelCommand, kernelPath, env: kernelEnvironment(home, stateRelative, r), service, unitPath, nextUnit })
    }
    const unit = renderUnit(await prepareServiceEnvironment?.())
    const state = await tree(home, stateRelative)
    if (!oldState) await writeFile(join(state, "machine-install-owner.json"), JSON.stringify({ format: FORMAT, installId: r.installId, port: r.port, service }), { flag: "wx", mode: 0o600 })
    const pending = join(scratch, "install")
    await mkdir(pending, { mode: 0o700 })
    await mkdir(join(pending, "releases"), { mode: 0o700 })
    for (const name of ["release-public-pin", "builder-public-pin"]) {
      await writeFile(join(pending, name), await regular(join(stage, name), 1024), { mode: 0o600, flag: "wx" })
    }
    await rename(image, join(pending, "releases", r.releaseDigest.slice(7)))
    await symlink(`releases/${r.releaseDigest.slice(7)}`, join(pending, "current"))
    await writeFile(join(pending, "install.json"), JSON.stringify({ format: FORMAT, installId: r.installId, service, port: r.port, releaseDigest: r.releaseDigest, unitDigest: digestOf(Buffer.from(unit)), unitContent: unit, sourceCommit: manifest.sourceCommit, sourceTree: manifest.sourceTree }), { mode: 0o600, flag: "wx" })
    // Exclusively claim the unit before publishing the marked root. Refuse a competing unit/root.
    await writeFile(unitPath, unit, { mode: 0o600, flag: "wx" })
    try {
      if (await metadata(root)) fail("install root appeared during publication")
      await rename(pending, root)
    } catch (error) { await rm(unitPath); throw error }
    await serviceManager(["daemon-reload"])
    return { installId: r.installId, status: "installed", releaseDigest: r.releaseDigest, enrolled: false }
  } finally {
    if (scratch) await rm(scratch, { recursive: true, force: true })
    await rm(lock, { recursive: true })
  }
}
if (typeof Bun === "undefined" && process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    if (Number(process.versions.node.split(".")[0]) < 22) fail("Node >=22 required")
    if (process.argv.length !== 3) fail("one bounded installer input required")
    let r, enrollment
    if (process.argv[2] === "--stdin") {
      let bytes = Buffer.alloc(0)
      for await (const chunk of process.stdin) { if (bytes.length + chunk.length > 8192) fail("bootstrap input exceeded limit"); bytes = Buffer.concat([bytes, chunk]) }
      const input = JSON.parse(bytes.toString("utf8")); bytes.fill(0)
      r = input.request; enrollment = input.enrollment
    } else r = JSON.parse(await regular(process.argv[2], 4096))
    try { process.stdout.write(`${JSON.stringify(await runMachine(r, { enrollment }))}\n`) }
    finally { if (enrollment) enrollment.ticket = "" }
  } catch (error) {
    // Target errors can contain paths/profile output. The home exposes only a bounded generic failure.
    process.stderr.write("MP-07/MP-08/MP-11: machine installation refused\n")
    process.exitCode = [75, 76, 77, 78].includes(error?.exitCode) ? error.exitCode : 1
  }
}
