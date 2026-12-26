#!/usr/bin/env bun
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2302: fixed landing check for Chariox Setup on a bare Linux host where Chariox
// has really run with an active agent in a Room:
//   install -> slice-build-context check -> run with one agent -> --repair -> foreign override
//   refusal -> --uninstall -> leftover/user-data audit -> clean reinstall -> optional bare teardown.
// Real systemd --user, real kernel, real Setup (from --setup install.sh URL or --bundle-dir local
// candidate bundle). Cloud, relay, and model default to local 127.0.0.1 stand-ins so the check
// runs unattended with zero staging access, zero release keys, and zero external model flakiness.
//
// Build one zero-dependency executable (keeps the target host bare, without Node/Bun):
//   bun build --compile scripts/drills/setup-lifecycle.mjs --outfile /tmp/setup-lifecycle
// Run on a bare host as an ordinary user with systemd --user (refuses root or existing installs):
//   setup-lifecycle (--setup URL | --bundle-dir DIR) --evidence DIR [--run-seconds 180] [--model PROVIDER/MODEL] [--leave-clean]
// Exits 0 on GREEN and 1 on RED; writes trial.log, cells.json, summary.json, and per-step logs in DIR.

import { execFileSync, spawn } from "node:child_process"
import { randomBytes } from "node:crypto"
import { accessSync, appendFileSync, constants, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmdirSync, rmSync, writeFileSync } from "node:fs"
import { homedir, userInfo } from "node:os"
import { join, resolve } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { fileURLToPath } from "node:url"
import {
  createLoopbackBundleServer,
  createLoopbackControlPlane,
  createLoopbackModelServer,
} from "./setup-lifecycle-cloud.test-support.mjs"

export const DEFAULT_RUN_SECONDS = 180
export const DEFAULT_SERVICE = "chariox-machine-local.service"
export const DEFAULT_PORT = 55139

const SLICE_PROVISIONER_RELATIVES = [
  "share/chariox/slice-build-context/apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh",
  "usr/lib/chariox/slice-build-context/apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh",
]

const SYSTEM_ARTIFACTS = [
  "/etc/apparmor.d/chariox-bwrap",
  "/etc/apparmor.d/chariox-app-bwrap",
  "/usr/lib/chariox/browser",
  "/var/lib/chariox-local-install/setup-browser",
]

const USAGE = "Usage: setup-lifecycle (--setup URL | --bundle-dir DIR) --evidence DIR [--run-seconds 180] [--model PROVIDER/MODEL] [--leave-clean]"

export function parseArgs(argv) {
  if (argv.includes("--help") || argv.includes("-h")) {
    return { help: true }
  }
  const flags = new Map()
  let leaveClean = false
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i]
    if (flag === "--leave-clean") {
      leaveClean = true
      continue
    }
    const value = argv[i + 1]
    if (!/^--(setup|bundle-dir|evidence|run-seconds|model)$/.test(flag) || !value || value.startsWith("--")) {
      throw new Error(`Invalid argument: ${flag ?? "(missing)"}. ${USAGE}`)
    }
    flags.set(flag, value)
    i += 1
  }
  const setupUrl = flags.get("--setup") ?? null
  const bundleDir = flags.get("--bundle-dir") ?? null
  const evidence = flags.get("--evidence")
  const model = flags.get("--model") ?? null
  if (setupUrl && bundleDir) {
    throw new Error("Pass either --setup or --bundle-dir, not both")
  }
  if (!setupUrl && !bundleDir) {
    throw new Error("--setup or --bundle-dir is required")
  }
  if (!evidence) throw new Error("--evidence is required")
  if (setupUrl) {
    let parsedUrl
    try {
      parsedUrl = new URL(setupUrl)
    } catch (error) {
      throw new Error(`--setup must be a valid URL: ${error.message}`)
    }
    if (!["http:", "https:"].includes(parsedUrl.protocol)) {
      throw new Error(`--setup must use http:// or https://, got ${parsedUrl.protocol}`)
    }
  }
  const rawSeconds = flags.get("--run-seconds")
  const runSeconds = rawSeconds === undefined ? DEFAULT_RUN_SECONDS : Number(rawSeconds)
  if (!Number.isFinite(runSeconds) || runSeconds < 0) {
    throw new Error(`--run-seconds must be a non-negative number, got ${rawSeconds}`)
  }
  return { help: false, setupUrl, bundleDir, evidence, runSeconds, model, leaveClean }
}

export function pathsForHost(home, uid, service = DEFAULT_SERVICE) {
  const machinesDir = join(home, ".local/share/chariox/machines")
  const dropIns = `/run/user/${uid}/systemd/user.control/${service}.d`
  return {
    machinesDir,
    root: join(machinesDir, "local"),
    lock: join(machinesDir, ".local.lock"),
    nodeDir: join(home, ".local/share/chariox/node"),
    providersDir: join(home, ".local/share/chariox/providers"),
    buildToolchainDir: join(home, ".local/share/chariox/build-toolchain"),
    shareRoot: join(home, ".local/share/chariox"),
    state: join(home, ".chariox/dev/machines/local"),
    workDir: join(home, "trial-project"),
    cliLink: join(home, ".local/bin/chariox"),
    setupLink: join(home, ".local/bin/chariox-setup"),
    unitFile: join(home, `.config/systemd/user/${service}`),
    wantsLink: join(home, `.config/systemd/user/default.target.wants/${service}`),
    dropIns,
    ownDropIn: join(dropIns, "50-MemoryMin.conf"),
    foreignDropInDir: join(home, `.config/systemd/user/${service}.d`),
  }
}

export function pathEntryExists(path) {
  try {
    lstatSync(path)
    return true
  } catch (error) {
    if (error && (error.code === "ENOENT" || error.code === "ENOTDIR")) {
      return false
    }
    throw error
  }
}

function isExecutableFile(path) {
  try {
    if (!lstatSync(path).isFile()) return false
    accessSync(path, constants.X_OK)
    return true
  } catch {
    return false
  }
}

export function findInstalledSliceProvisioner(installRoot, { checkExecutable = isExecutableFile } = {}) {
  const current = join(installRoot, "current")
  const checked = SLICE_PROVISIONER_RELATIVES.map(rel => join(current, rel))
  for (const candidate of checked) {
    if (checkExecutable(candidate)) {
      return { found: true, path: candidate, checked }
    }
  }
  return { found: false, path: null, checked }
}

export function assertBareHost({ uid, home, exists = pathEntryExists }) {
  if (uid === 0) {
    throw new Error("Run setup-lifecycle as an ordinary non-root user with systemd --user, like a customer.")
  }
  const paths = pathsForHost(home, uid)
  const mustBeAbsent = [
    paths.root,
    paths.lock,
    paths.state,
    paths.nodeDir,
    paths.buildToolchainDir,
    paths.providersDir,
    paths.cliLink,
    paths.setupLink,
    paths.unitFile,
    paths.wantsLink,
    ...SYSTEM_ARTIFACTS,
  ]
  const found = mustBeAbsent.filter(target => exists(target))
  if (found.length > 0) {
    throw new Error(`This host already has Chariox (${found.join(", ")}); row 2302 requires a bare host.`)
  }
  return paths
}

function removeSystemArtifact(path) {
  try {
    rmSync(path, { recursive: true, force: true })
  } catch (error) {
    if (error && (error.code === "EACCES" || error.code === "EPERM")) {
      execFileSync("sudo", ["-n", "rm", "-rf", "--", path], { stdio: "ignore" })
      return
    }
    throw error
  }
}

function removeIfEmptyDir(path) {
  try {
    if (pathEntryExists(path) && lstatSync(path).isDirectory() && readdirSync(path).length === 0) {
      rmdirSync(path)
    }
  } catch {
    // Best-effort cleanup of empty parent directories.
  }
}

export function teardownCreatedArtifacts({
  paths,
  preExisting,
  exists = pathEntryExists,
  remove = target => rmSync(target, { recursive: true, force: true }),
  removeSystem = removeSystemArtifact,
  rmdirIfEmpty = removeIfEmptyDir,
  onWarn = () => {},
}) {
  const ownTargets = [
    paths.root,
    paths.lock,
    paths.cliLink,
    paths.setupLink,
    paths.unitFile,
    paths.wantsLink,
    paths.dropIns,
    paths.foreignDropInDir,
    paths.state,
    paths.workDir,
  ]
  for (const target of ownTargets) {
    if (!exists(target)) continue
    try {
      remove(target)
    } catch (error) {
      onWarn(`cleanup failed for ${target}: ${error.message}`)
    }
  }
  const conditionalUserTargets = [
    [!preExisting.nodeDir, paths.nodeDir],
    [!preExisting.buildToolchainDir, paths.buildToolchainDir],
    [!preExisting.providersDir, paths.providersDir],
  ]
  for (const [shouldRemove, target] of conditionalUserTargets) {
    if (!shouldRemove || !exists(target)) continue
    try {
      remove(target)
    } catch (error) {
      onWarn(`cleanup failed for ${target}: ${error.message}`)
    }
  }
  for (const sysPath of SYSTEM_ARTIFACTS) {
    if (preExisting.system?.[sysPath] || !exists(sysPath)) continue
    try {
      removeSystem(sysPath)
    } catch (error) {
      onWarn(`cleanup failed for ${sysPath}: ${error.message}`)
    }
  }
  rmdirIfEmpty(paths.machinesDir)
  rmdirIfEmpty(paths.shareRoot)
}

export function snapshotPreExisting(paths, exists = pathEntryExists) {
  return {
    nodeDir: exists(paths.nodeDir),
    providersDir: exists(paths.providersDir),
    buildToolchainDir: exists(paths.buildToolchainDir),
    system: Object.fromEntries(SYSTEM_ARTIFACTS.map(path => [path, exists(path)])),
  }
}

export function findUninstallLeftovers({
  paths,
  preExisting,
  loadState,
  dropInPaths,
  runningProcesses = [],
  exists = pathEntryExists,
  listDir = dir => (existsSync(dir) && lstatSync(dir).isDirectory() ? readdirSync(dir) : []),
}) {
  const leftovers = []
  const mustBeGone = [
    ["install root", paths.root],
    ["install lock", paths.lock],
    ["CLI link", paths.cliLink],
    ["Setup link", paths.setupLink],
    ["systemd user unit", paths.unitFile],
    ["systemd wants symlink", paths.wantsLink],
    ["runtime MemoryMin drop-in dir", paths.dropIns],
  ]
  for (const [label, target] of mustBeGone) {
    if (exists(target)) leftovers.push(`${label} still exists: ${target}`)
  }
  if (loadState !== "not-found") {
    leftovers.push(`systemd LoadState is ${JSON.stringify(loadState)}, expected "not-found"`)
  }
  if (dropInPaths !== "") {
    leftovers.push(`systemd DropInPaths is ${JSON.stringify(dropInPaths)}, expected ""`)
  }
  if (!preExisting.nodeDir && exists(paths.nodeDir)) {
    leftovers.push(`Setup-installed Node.js still exists: ${paths.nodeDir}`)
  }
  if (!preExisting.buildToolchainDir && exists(paths.buildToolchainDir)) {
    leftovers.push(`Setup-installed build toolchain still exists: ${paths.buildToolchainDir}`)
  }
  for (const sysPath of SYSTEM_ARTIFACTS) {
    if (!preExisting.system?.[sysPath] && exists(sysPath)) {
      leftovers.push(`Setup-installed host artifact still exists: ${sysPath}`)
    }
  }
  for (const entry of listDir(paths.machinesDir)) {
    leftovers.push(`unexpected entry in ${paths.machinesDir}: ${entry}`)
  }
  for (const proc of runningProcesses) {
    if (proc.startsWith("ps lookup failed:")) {
      leftovers.push(proc)
    } else if (proc.includes(paths.root)) {
      leftovers.push(`lingering Chariox process: ${proc}`)
    }
  }
  return leftovers
}

export function findUserDataLoss({
  paths,
  exists = existsSync,
  isDir = target => exists(target) && lstatSync(target).isDirectory(),
  listDir = dir => (exists(dir) ? readdirSync(dir) : []),
}) {
  const missing = []
  if (!isDir(paths.state) || listDir(paths.state).length === 0) {
    missing.push(`user Chariox data missing or empty: ${paths.state}`)
  }
  if (!isDir(paths.workDir)) {
    missing.push(`user project directory missing: ${paths.workDir}`)
  }
  return missing
}

export async function fetchAllTurns(rpc, sessionId, agentId, { pageSize = 20, maxPages = 50 } = {}) {
  const byId = new Map()
  let cursor = undefined
  for (let page = 0; page < maxPages; page++) {
    const request = {
      session_id: sessionId,
      agent_ids: [agentId],
      latest_prompt_count: pageSize,
      include_prefetched_content: true,
    }
    if (cursor !== undefined) request.cursor = cursor
    const response = await rpc({ GetSessionHistoryOutline: request })
    const entry = response?.SessionHistoryOutline?.agents?.[0]
    const pageTurns = entry?.turns ?? []
    for (const turn of pageTurns) {
      if (turn?.prompt_id && !byId.has(turn.prompt_id)) {
        byId.set(turn.prompt_id, turn)
      }
    }
    const next = entry?.next_cursor ?? null
    if (!next || pageTurns.length === 0) break
    if (cursor !== undefined && JSON.stringify(next) === JSON.stringify(cursor)) break
    cursor = next
  }
  return [...byId.values()]
}

export function formatCellReport(cells, summary) {
  const lines = cells.map(entry => `${entry.status === "good" ? "PASS" : "FAIL"} ${entry.name}${entry.detail ? `: ${entry.detail}` : ""}`)
  lines.push(`TOTAL: ${summary.good}/${cells.length} good, ${summary.bad} bad (${summary.verdict})`)
  return `${lines.join("\n")}\n`
}

function listOwnCharioxProcesses(installRoot) {
  let out = ""
  try {
    out = execFileSync("ps", ["-u", String(userInfo().uid), "-o", "pid=,args="], { encoding: "utf8" })
  } catch (error) {
    return [`ps lookup failed: ${error.message}`]
  }
  return out
    .split("\n")
    .map(line => line.trim())
    .filter(line => line.includes(installRoot))
}

export async function runLifecycle({
  setupUrl = null,
  bundleDir = null,
  evidence,
  runSeconds,
  model = null,
  leaveClean = false,
  deadlineMs = 25 * 60_000,
  cleanupUninstallTimeoutMs = 45_000,
  home = homedir(),
  uid = userInfo().uid,
  exists = pathEntryExists,
  systemctl = (...args) => execFileSync("systemctl", ["--user", ...args], { encoding: "utf8" }).trim(),
  createControlPlane = createLoopbackControlPlane,
  createBundleServer = createLoopbackBundleServer,
  createModelServer = createLoopbackModelServer,
}) {
  const paths = assertBareHost({ uid, home, exists })
  const preExisting = snapshotPreExisting(paths, exists)
  mkdirSync(evidence, { recursive: true })

  const cells = []
  const timings = {}
  const startedAll = Date.now()
  const say = text => {
    const line = `${new Date().toISOString().slice(11, 19)} ${text}`
    console.log(line)
    appendFileSync(join(evidence, "trial.log"), `${line}\n`)
  }
  function cell(name, good, detail = "") {
    cells.push({ name, status: good ? "good" : "bad", detail })
    writeFileSync(join(evidence, "cells.json"), `${JSON.stringify(cells, null, 2)}\n`)
    say(`${good ? "good" : "BAD "} ${name}${detail ? `: ${detail}` : ""}`)
    return good
  }
  const property = name => systemctl("show", DEFAULT_SERVICE, `--property=${name}`, "--value")

  const runAbort = new AbortController()
  const sleep = async ms => {
    if (runAbort.signal.aborted) throw runAbort.signal.reason
    try {
      await delay(ms, undefined, { signal: runAbort.signal })
    } catch (error) {
      if (runAbort.signal.aborted) throw runAbort.signal.reason
      throw error
    }
  }

  async function until(check, what, seconds) {
    const end = Date.now() + seconds * 1000
    let last
    while (Date.now() < end) {
      if (runAbort.signal.aborted) throw runAbort.signal.reason
      try {
        const value = await check()
        if (value) return value
      } catch (error) {
        if (runAbort.signal.aborted) throw runAbort.signal.reason
        last = error
      }
      await sleep(500)
    }
    throw new Error(`${what}: not within ${seconds} s${last ? ` (${last.message})` : ""}`)
  }

  const controlPlane = createControlPlane()
  const bundleServer = bundleDir ? await createBundleServer(bundleDir) : null
  const modelServer = model ? null : await createModelServer()
  const activeModel = model ?? modelServer.model

  async function setup(label, ...rest) {
    const lastArg = rest.at(-1)
    const hasOptions = Boolean(lastArg && typeof lastArg === "object")
    const allowAfterAbort = Boolean(hasOptions && lastArg.allowAfterAbort)
    const timeoutMs = hasOptions && Number.isFinite(lastArg.timeoutMs) ? lastArg.timeoutMs : null
    const args = hasOptions ? rest.slice(0, -1) : rest
    if (!allowAfterAbort && runAbort.signal.aborted) {
      throw runAbort.signal.reason
    }
    const started = Date.now()
    let displayCmd
    let child
    if (bundleServer) {
      const cliArgs = [...args, "--release-base", bundleServer.releaseBase, "--api-url", controlPlane.apiUrl]
      displayCmd = `${bundleServer.setupBin} ${cliArgs.join(" ")}`
      say(`$ ${displayCmd}`)
      child = spawn(bundleServer.setupBin, cliArgs, { stdio: ["ignore", "pipe", "pipe"] })
    } else {
      displayCmd = `curl -fsSL '${setupUrl}' | sh -s -- ${[...args, "--api-url", controlPlane.apiUrl].join(" ")}`
      say(`$ ${displayCmd}`)
      child = spawn("bash", ["-o", "pipefail", "-c", displayCmd], { stdio: ["ignore", "pipe", "pipe"] })
    }
    let text = ""
    for (const stream of [child.stdout, child.stderr]) {
      stream.on("data", chunk => { text += chunk })
    }
    const stepAbort = new AbortController()
    const stepTimer = timeoutMs === null ? null : setTimeout(() => {
      stepAbort.abort(new Error(`${label}: not within ${Math.max(1, Math.round(timeoutMs / 1000))} s`))
    }, timeoutMs)
    const activeSignal = allowAfterAbort ? stepAbort.signal : runAbort.signal
    const onAbort = () => {
      try {
        child.kill("SIGTERM")
      } catch {
        // Child already exited.
      }
    }
    activeSignal.addEventListener("abort", onAbort, { once: true })
    let code = null
    try {
      code = await new Promise(done => {
        let settled = false
        let graceTimer = null
        const finish = exitCode => {
          if (settled) return
          settled = true
          if (graceTimer) clearTimeout(graceTimer)
          done(exitCode)
        }
        const onGraceAbort = () => {
          graceTimer = setTimeout(() => finish(null), 5_000)
        }
        activeSignal.addEventListener("abort", onGraceAbort, { once: true })
        child.once("close", exitCode => {
          activeSignal.removeEventListener("abort", onGraceAbort)
          finish(exitCode)
        })
      })
    } finally {
      if (stepTimer) clearTimeout(stepTimer)
      activeSignal.removeEventListener("abort", onAbort)
    }
    const seconds = Number(((Date.now() - started) / 1000).toFixed(1))
    timings[label] = seconds
    writeFileSync(join(evidence, `${label}.txt`), `$ ${displayCmd}\n${text}\n[ended with ${code} after ${seconds} s]\n`)
    if (activeSignal.aborted) {
      throw activeSignal.reason
    }
    const last = text.trim().split("\n").filter(Boolean).at(-1) ?? ""
    return { good: code === 0, text, seconds, detail: `${seconds} s, "${last}"` }
  }

  async function rpc(request) {
    const id = randomBytes(8).toString("hex")
    const token = readFileSync(join(paths.state, `state/kernel-local-auth/${DEFAULT_PORT}.token`), "utf8").trim()
    const socket = new WebSocket(`ws://127.0.0.1:${DEFAULT_PORT}/kernel`, { headers: { authorization: `Bearer ${token}` } })
    try {
      return await new Promise((done, refuse) => {
        const timer = setTimeout(() => refuse(new Error(`${Object.keys(request)[0]}: no answer`)), 20_000)
        socket.onerror = () => {
          clearTimeout(timer)
          refuse(new Error("the kernel does not answer"))
        }
        socket.onopen = () => socket.send(JSON.stringify({ type: "request", request_id: id, request }))
        socket.onmessage = event => {
          const value = JSON.parse(event.data)
          if (value.request_id !== id) return
          clearTimeout(timer)
          const failed = value.response?.Error ?? value.error
          if (failed) refuse(new Error(`${Object.keys(request)[0]}: ${failed.message ?? JSON.stringify(failed)}`))
          else done(value.response)
        }
      })
    } finally {
      socket.close()
    }
  }

  const identity = async () => {
    const s = (await rpc({ RelayStatus: null })).RelayStatus.status
    return { kernel: s.daemon_id, machine: s.machine_id, connected: s.connected }
  }
  const running = () => until(async () => (await identity()).connected && identity(), "Chariox runs and is connected", 90)
  const version = () => JSON.parse(readFileSync(join(paths.root, "current/manifest.json"), "utf8")).version
  const kernelHash = () => execFileSync("sha256sum", [join(paths.root, "current/bin/chariox-kernel")], { encoding: "utf8" }).slice(0, 12)

  let room
  let agent
  async function openRoom() {
    mkdirSync(paths.workDir, { recursive: true })
    writeFileSync(join(paths.workDir, "user-note.txt"), "kept by person\n")
    if (modelServer) {
      writeFileSync(join(paths.workDir, "opencode.json"), `${JSON.stringify({
        $schema: "https://opencode.ai/config.json",
        provider: {
          openai: {
            options: { baseURL: modelServer.baseUrl, apiKey: "trial-local" },
            models: {
              "gpt-4o-mini": { name: "GPT-4o mini" },
            },
          },
        },
      }, null, 2)}\n`)
    }
    const profile = (await rpc({ GetProviderAccountProfile: { provider: "opencode", account_profile: "default" } }))
      .ProviderAccountProfile.profile.profile_id
    const made = (await rpc({
      CreateSession: {
        workspace_id: paths.workDir,
        worktree_id: paths.workDir,
        alias: "trial",
        agent_defaults: { provider: "opencode", account_profile: profile, model: activeModel, effort: null, permission_level: "yolo" },
      },
    })).SessionCreated
    room = made.session.id
    agent = made.agent.id
    await rpc({
      LaunchProviderRun: {
        session_id: room,
        agent_id: agent,
        adapter_key: "opencode",
        provider: "opencode",
        account_profile: profile,
        model: activeModel,
        variant: null,
        native_tui: false,
      },
    })
  }

  const latestTurns = async () => (
    (await rpc({
      GetSessionHistoryOutline: {
        session_id: room,
        agent_ids: [agent],
        latest_prompt_count: 20,
        include_prefetched_content: true,
      },
    })).SessionHistoryOutline.agents[0]?.turns ?? []
  )

  async function talk(text) {
    const beforeIds = new Set((await latestTurns()).map(turn => turn.prompt_id))
    const attachment = (await rpc({
      AttachToSession: { session_id: room, client_id: "trial-person", capability_level: "FullTerminal" },
    })).SessionAttached.attachment.id
    await rpc({
      SubmitPrompt: { session_id: room, attachment_id: attachment, target_agent_id: agent, prompt: text, attachments: [] },
    })
    const asked = Date.now()
    const all = await until(async () => {
      const now = await latestTurns()
      return now.some(turn => !beforeIds.has(turn.prompt_id))
        && now.every(turn => ["completed", "failed", "cancelled"].includes(turn.lifecycle))
        && now
    }, "the agent's answer", 240)
    const added = all.filter(turn => !beforeIds.has(turn.prompt_id))
    const newest = added.at(-1) ?? all.at(-1)
    if (newest.lifecycle !== "completed") {
      throw new Error(`the agent's turn ended ${newest.lifecycle}: ${JSON.stringify(newest).slice(-600)}`)
    }
    say(`turn ${newest.prompt_id} ended after ${Math.round((Date.now() - asked) / 1000)} s`)
    return { newest, added, latest: all }
  }

  const word = `kiwi-${randomBytes(3).toString("hex")}`
  let rememberedPromptId = null
  async function roomIsThere(when) {
    const rooms = (await rpc({ ListSessions: null })).SessionsListed.sessions
    const all = await fetchAllTurns(rpc, room, agent)
    const rememberedTurn = rememberedPromptId
      ? all.find(turn => turn.prompt_id === rememberedPromptId)
      : all.find(turn => JSON.stringify(turn).includes(word))
    cell(`${when}: the Room is there`, rooms.some(entry => entry.id === room))
    cell(
      `${when}: the conversation is there`,
      Boolean(rememberedTurn && JSON.stringify(rememberedTurn).includes(word)),
      `${all.length} turns`,
    )
    const { added } = await talk("Which word did I ask you to remember? Answer with that word only.")
    cell(`${when}: the agent goes on and knows the word`, JSON.stringify(added).includes(word))
  }

  function checkSliceContext(when) {
    const found = findInstalledSliceProvisioner(paths.root)
    cell(
      `${when}: slice-build-context provisioner is installed`,
      found.found,
      found.found ? found.path : `missing (${found.checked.join(" | ")})`,
    )
  }

  const setsItsMemory = when => until(() => existsSync(paths.ownDropIn), "the kernel sets its MemoryMin", 60).then(
    () => cell(
      `${when}: the kernel has set its own MemoryMin`,
      property("DropInPaths") === paths.ownDropIn,
      readFileSync(paths.ownDropIn, "utf8").trim().split("\n").at(-1),
    ),
    error => cell(`${when}: the kernel has set its own MemoryMin`, false, error.message),
  )

  const deadlineMinutes = Math.max(1, Math.round(deadlineMs / 60_000))
  const deadline = setTimeout(() => {
    if (!runAbort.signal.aborted) {
      runAbort.abort(new Error(`not within ${deadlineMinutes} minutes`))
    }
  }, deadlineMs)
  const onSigTerm = () => {
    if (!runAbort.signal.aborted) runAbort.abort(new Error("stopped by SIGTERM"))
  }
  const onSigInt = () => {
    if (!runAbort.signal.aborted) runAbort.abort(new Error("stopped by SIGINT"))
  }
  process.on("SIGTERM", onSigTerm)
  process.on("SIGINT", onSigInt)

  let installedVersion = null
  let installedKernelHash = null
  try {
    const installed = await setup("1-install")
    if (cell("Chariox installs", installed.good, installed.detail)) {
      checkSliceContext("after the install")
      const first = await running()
      const since = Date.now()
      installedVersion = version()
      installedKernelHash = kernelHash()
      say(`runs: version ${installedVersion}, kernel ${installedKernelHash}`)

      await openRoom()
      const initial = await talk(`Remember this word: ${word}. Answer with OK only.`)
      rememberedPromptId = initial.newest.prompt_id
      await setsItsMemory("after the install")
      while (Date.now() - since < runSeconds * 1000) {
        await sleep(20_000)
        await talk("Answer with OK only.")
      }
      timings.activeRunSeconds = Math.round((Date.now() - since) / 1000)
      say(`has run ${timings.activeRunSeconds} s with a Room in use, ${(await fetchAllTurns(rpc, room, agent)).length} turns`)

      const repaired = await setup("2-repair", "--repair")
      cell("--repair works while Chariox runs", repaired.good, repaired.detail)
      checkSliceContext("after the repair")
      const fixed = await running()
      cell("after the repair: the same machine and kernel", fixed.kernel === first.kernel && fixed.machine === first.machine)
      await roomIsThere("after the repair")
      cell("the person signed in only once", controlPlane.approvals.length === 1, `${controlPlane.approvals.length}`)

      const foreignFile = join(paths.foreignDropInDir, "override.conf")
      mkdirSync(paths.foreignDropInDir, { recursive: true })
      writeFileSync(foreignFile, "[Service]\nEnvironment=SOMEBODY=else\n")
      systemctl("daemon-reload")
      const refused = await setup("3-foreign-setting", "--uninstall")
      cell(
        "another setting is refused by name",
        !refused.good && refused.text.includes(foreignFile) && property("ActiveState") === "active",
        refused.detail,
      )
      rmSync(paths.foreignDropInDir, { recursive: true })
      systemctl("daemon-reload")

      const removed = await setup("4-uninstall", "--uninstall")
      cell("--uninstall works while Chariox runs", removed.good, removed.detail)

      const leftovers = findUninstallLeftovers({
        paths,
        preExisting,
        loadState: property("LoadState"),
        dropInPaths: property("DropInPaths"),
        runningProcesses: listOwnCharioxProcesses(paths.root),
      })
      cell("after the uninstall: no Chariox program, service, setting or process remains", leftovers.length === 0, leftovers.join("; "))
      const shareRemaining = existsSync(paths.shareRoot) ? readdirSync(paths.shareRoot) : []
      say(`remaining under ${paths.shareRoot}: ${shareRemaining.join(", ") || "(none)"}`)

      const userLoss = findUserDataLoss({ paths })
      const userNoteOk = existsSync(join(paths.workDir, "user-note.txt"))
        && readFileSync(join(paths.workDir, "user-note.txt"), "utf8") === "kept by person\n"
      if (!userNoteOk) userLoss.push("user-note.txt in trial-project changed or missing")
      cell("after the uninstall: the person's data and project files are intact", userLoss.length === 0, userLoss.join("; "))

      const again = await setup("5-install-again")
      if (cell("a new install works afterwards", again.good, again.detail)) {
        checkSliceContext("after the new install")
        const back = await running()
        cell("after the new install: the same machine and kernel", back.kernel === first.kernel && back.machine === first.machine)
        await roomIsThere("after the new install")
        await setsItsMemory("after the new install")
      }
    }
  } catch (error) {
    if (runAbort.signal.aborted) {
      cell("the trial ends", false, runAbort.signal.reason?.message ?? String(error))
    } else {
      cell("the trial runs to its end", false, error.stack?.split("\n").slice(0, 2).join(" ") ?? String(error))
    }
  } finally {
    clearTimeout(deadline)
    if (leaveClean) {
      if (pathEntryExists(paths.foreignDropInDir)) {
        rmSync(paths.foreignDropInDir, { recursive: true, force: true })
        try {
          systemctl("daemon-reload")
        } catch (error) {
          say(`cleanup daemon-reload skipped: ${error.message}`)
        }
      }
      if (pathEntryExists(paths.root)) {
        const cleaned = await setup("6-cleanup-uninstall", "--uninstall", {
          allowAfterAbort: true,
          timeoutMs: cleanupUninstallTimeoutMs,
        }).catch(error => {
          say(`cleanup uninstall warning: ${error.message}`)
          return { good: false, detail: error.message }
        })
        if (!cleaned.good) {
          cell("cleanup uninstall works", false, cleaned.detail || "cleanup uninstall failed")
          try {
            systemctl("disable", "--now", DEFAULT_SERVICE)
          } catch (error) {
            say(`cleanup disable skipped: ${error.message}`)
          }
          try {
            systemctl("daemon-reload")
          } catch (error) {
            say(`cleanup daemon-reload skipped: ${error.message}`)
          }
        }
      }
      teardownCreatedArtifacts({ paths, preExisting, exists, onWarn: say })
      try {
        systemctl("daemon-reload")
      } catch (error) {
        say(`cleanup daemon-reload skipped: ${error.message}`)
      }
    }
    process.off("SIGTERM", onSigTerm)
    process.off("SIGINT", onSigInt)
    controlPlane.stop()
    bundleServer?.stop()
    modelServer?.stop()
  }

  timings.totalSeconds = Number(((Date.now() - startedAll) / 1000).toFixed(1))
  const bad = cells.filter(entry => entry.status === "bad")
  const verdict = bad.length ? "RED" : "GREEN"
  const summary = {
    verdict,
    good: cells.length - bad.length,
    bad: bad.length,
    setupUrl,
    bundleDir,
    model: activeModel,
    version: installedVersion,
    kernelHash: installedKernelHash,
    timings,
  }
  writeFileSync(join(evidence, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`)
  say(`${verdict}: ${summary.good} good, ${summary.bad} bad in ${timings.totalSeconds} s${bad.length ? ` (${bad.map(entry => entry.name).join("; ")})` : ""}`)
  process.stdout.write(formatCellReport(cells, summary))
  return { verdict, good: summary.good, bad: summary.bad, exitCode: bad.length ? 1 : 0 }
}

const isEntrypoint = Boolean(import.meta.main)
  || (Boolean(process.argv[1]) && resolve(process.argv[1]) === fileURLToPath(import.meta.url))

if (isEntrypoint) {
  const parsed = parseArgs(process.argv.slice(2))
  if (parsed.help) {
    console.log(USAGE)
    process.exit(0)
  }
  const result = await runLifecycle(parsed)
  process.exit(result.exitCode)
}
