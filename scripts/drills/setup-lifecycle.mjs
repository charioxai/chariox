#!/usr/bin/env bun
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2302: fixed landing check for Chariox Setup on a bare Linux host where Chariox
// has really run for several minutes with an active agent in a Room:
//   install -> run with one agent -> --repair -> foreign override refusal -> --uninstall -> clean reinstall.
// Real systemd --user, real kernel, real Setup from its install.sh URL. Only Cloud/relay are local
// loopback stand-ins so the check runs unattended without interactive sign-in.
//
// Build one zero-dependency executable (keeps the target host bare, without Node/Bun):
//   bun build --compile scripts/drills/setup-lifecycle.mjs --outfile /tmp/setup-lifecycle
// Run on a bare host as an ordinary user with systemd --user (refuses root or existing installs):
//   setup-lifecycle --setup https://.../install.sh --evidence DIR [--run-seconds 180]
// Exits 0 on GREEN and 1 on RED; writes trial.log, cells.json, summary.json, and per-step logs in DIR.

import { execFileSync, spawn } from "node:child_process"
import { randomBytes } from "node:crypto"
import { appendFileSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { homedir, userInfo } from "node:os"
import { join, resolve } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { fileURLToPath } from "node:url"

export const DEFAULT_RUN_SECONDS = 180
export const DEFAULT_SERVICE = "chariox-machine-local.service"
export const DEFAULT_PORT = 55139

const SYSTEM_ARTIFACTS = [
  "/etc/apparmor.d/chariox-bwrap",
  "/etc/apparmor.d/chariox-app-bwrap",
  "/usr/lib/chariox/browser",
  "/var/lib/chariox-local-install/setup-browser",
]

export function parseArgs(argv) {
  if (argv.includes("--help") || argv.includes("-h")) {
    return { help: true }
  }
  const flags = new Map()
  for (let i = 0; i < argv.length; i += 2) {
    const flag = argv[i]
    const value = argv[i + 1]
    if (!/^--(setup|evidence|run-seconds)$/.test(flag) || !value || value.startsWith("--")) {
      throw new Error(`Invalid argument: ${flag ?? "(missing)"}. Usage: setup-lifecycle --setup URL --evidence DIR [--run-seconds 180]`)
    }
    flags.set(flag, value)
  }
  const setupUrl = flags.get("--setup")
  const evidence = flags.get("--evidence")
  if (!setupUrl) throw new Error("--setup is required")
  if (!evidence) throw new Error("--evidence is required")
  let parsedUrl
  try {
    parsedUrl = new URL(setupUrl)
  } catch (error) {
    throw new Error(`--setup must be a valid URL: ${error.message}`)
  }
  if (!["http:", "https:"].includes(parsedUrl.protocol)) {
    throw new Error(`--setup must use http:// or https://, got ${parsedUrl.protocol}`)
  }
  const rawSeconds = flags.get("--run-seconds")
  const runSeconds = rawSeconds === undefined ? DEFAULT_RUN_SECONDS : Number(rawSeconds)
  if (!Number.isFinite(runSeconds) || runSeconds < 0) {
    throw new Error(`--run-seconds must be a non-negative number, got ${rawSeconds}`)
  }
  return { help: false, setupUrl, evidence, runSeconds }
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

export function assertBareHost({ uid, home, exists = existsSync }) {
  if (uid === 0) {
    throw new Error("Run setup-lifecycle as an ordinary non-root user with systemd --user, like a customer.")
  }
  const paths = pathsForHost(home, uid)
  if (exists(paths.root) || exists(paths.state)) {
    throw new Error(`This host already has Chariox (${paths.root} or ${paths.state}); row 2302 requires a bare host.`)
  }
  return paths
}

export function snapshotPreExisting(paths, exists = existsSync) {
  return {
    nodeDir: exists(paths.nodeDir),
    providersDir: exists(paths.providersDir),
    system: Object.fromEntries(SYSTEM_ARTIFACTS.map(path => [path, exists(path)])),
  }
}

export function findUninstallLeftovers({
  paths,
  preExisting,
  loadState,
  dropInPaths,
  runningProcesses = [],
  exists = existsSync,
  listDir = dir => (exists(dir) ? readdirSync(dir) : []),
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
  for (const sysPath of SYSTEM_ARTIFACTS) {
    if (!preExisting.system?.[sysPath] && exists(sysPath)) {
      leftovers.push(`Setup-installed host artifact still exists: ${sysPath}`)
    }
  }
  for (const entry of listDir(paths.machinesDir)) {
    leftovers.push(`unexpected entry in ${paths.machinesDir}: ${entry}`)
  }
  for (const proc of runningProcesses) {
    if (proc.includes(paths.root)) {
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

function createLoopbackControlPlane() {
  const devices = new Map()
  const credentials = new Map()
  const approvals = []
  const relay = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request, server) {
      return server.upgrade(request, { headers: { "x-chariox-registration-challenge": "trial-challenge" } })
        ? undefined
        : new Response("", { status: 404 })
    },
    websocket: {
      message(socket, raw) {
        const frame = JSON.parse(raw)
        if (frame.kind === "daemon_register") {
          socket.send(JSON.stringify({ kind: "daemon_registered" }))
        } else if (frame.kind === "daemon_metadata_query") {
          socket.send(JSON.stringify({
            kind: "daemon_metadata_response",
            request_id: frame.request_id,
            kernels: [],
            machines: [],
            error: null,
          }))
        }
      },
    },
  })
  const cloud = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname
      const text = await request.text()
      let body = {}
      if (text) {
        try {
          body = JSON.parse(text)
        } catch {
          body = {}
        }
      }
      const answer = (status, value) => Response.json(value, { status })
      if (path === "/auth/device/start") {
        const deviceCode = randomBytes(24).toString("hex")
        devices.set(deviceCode, body)
        approvals.push(body.kernelId)
        return answer(201, {
          deviceCode,
          userCode: "TRIAL",
          verificationUrl: `http://127.0.0.1:${cloud.port}/approve`,
          expiresAt: new Date(Date.now() + 60_000).toISOString(),
          intervalSeconds: 1,
        })
      }
      if (path === "/auth/device/poll") {
        const who = devices.get(body.deviceCode)
        if (!who) return answer(401, {})
        devices.delete(body.deviceCode)
        const kernelCredential = randomBytes(32).toString("hex")
        credentials.set(kernelCredential, who.kernelId)
        return answer(200, {
          status: "approved",
          kernelCredential,
          profile: {
            email: "trial@example.test",
            accountId: "account-trial",
            userId: "trial",
            accountSlug: "trial",
            realmId: "trial",
            issuerId: "trial",
            relayUrl: `ws://127.0.0.1:${relay.port}`,
            kernelId: who.kernelId,
            machineId: who.machineId,
            publicKeyThumbprint: who.publicKeyThumbprint,
          },
        })
      }
      if (path === "/relay/token") {
        if (credentials.get(body.kernelCredential) !== body.subject) return answer(401, {})
        const payload = Buffer.from(JSON.stringify({
          exp: Math.floor(Date.now() / 1000) + 600,
          realm_id: "trial",
          aud: `ws://127.0.0.1:${relay.port}/`,
          public_key_thumbprint: body.publicKeyThumbprint,
        })).toString("base64url")
        return answer(200, {
          token: `trial.${payload}.trial`,
          expiresAt: new Date(Date.now() + 600_000).toISOString(),
        })
      }
      if (path === "/kernels/presence") return answer(200, {})
      if (path.startsWith("/relay/targets")) return answer(200, { targets: [] })
      return answer(404, {})
    },
  })
  return {
    apiUrl: `http://127.0.0.1:${cloud.port}`,
    approvals,
    stop() {
      cloud.stop(true)
      relay.stop(true)
    },
  }
}

async function runLifecycle({ setupUrl, evidence, runSeconds }) {
  const home = homedir()
  const uid = userInfo().uid
  const paths = assertBareHost({ uid, home })
  const preExisting = snapshotPreExisting(paths)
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
  const systemctl = (...args) => execFileSync("systemctl", ["--user", ...args], { encoding: "utf8" }).trim()
  const property = name => systemctl("show", DEFAULT_SERVICE, `--property=${name}`, "--value")

  async function until(check, what, seconds) {
    const end = Date.now() + seconds * 1000
    let last
    while (Date.now() < end) {
      try {
        const value = await check()
        if (value) return value
      } catch (error) {
        last = error
      }
      await delay(500)
    }
    throw new Error(`${what}: not within ${seconds} s${last ? ` (${last.message})` : ""}`)
  }

  const controlPlane = createLoopbackControlPlane()

  async function setup(label, ...args) {
    const line = `curl -fsSL '${setupUrl}' | sh -s -- ${[...args, "--api-url", controlPlane.apiUrl].join(" ")}`
    say(`$ ${line}`)
    const child = spawn("bash", ["-o", "pipefail", "-c", line], { stdio: ["ignore", "pipe", "pipe"] })
    let text = ""
    for (const stream of [child.stdout, child.stderr]) {
      stream.on("data", chunk => { text += chunk })
    }
    const started = Date.now()
    const code = await new Promise(done => child.once("close", done))
    const seconds = Number(((Date.now() - started) / 1000).toFixed(1))
    timings[label] = seconds
    writeFileSync(join(evidence, `${label}.txt`), `$ ${line}\n${text}\n[ended with ${code} after ${seconds} s]\n`)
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
    const profile = (await rpc({ GetProviderAccountProfile: { provider: "opencode", account_profile: "default" } }))
      .ProviderAccountProfile.profile.profile_id
    const model = "opencode/big-pickle"
    const made = (await rpc({
      CreateSession: {
        workspace_id: paths.workDir,
        worktree_id: paths.workDir,
        alias: "trial",
        agent_defaults: { provider: "opencode", account_profile: profile, model, effort: null, permission_level: "yolo" },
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
        model,
        variant: null,
        native_tui: false,
      },
    })
  }

  const turns = async () => (
    (await rpc({
      GetSessionHistoryOutline: {
        session_id: room,
        agent_ids: [agent],
        latest_prompt_count: 40,
        include_prefetched_content: true,
      },
    })).SessionHistoryOutline.agents[0]?.turns ?? []
  )

  async function talk(text) {
    const before = (await turns()).length
    const attachment = (await rpc({
      AttachToSession: { session_id: room, client_id: "trial-person", capability_level: "FullTerminal" },
    })).SessionAttached.attachment.id
    await rpc({
      SubmitPrompt: { session_id: room, attachment_id: attachment, target_agent_id: agent, prompt: text, attachments: [] },
    })
    const asked = Date.now()
    const all = await until(async () => {
      const now = await turns()
      return now.length > before && now.every(turn => ["completed", "failed", "cancelled"].includes(turn.lifecycle)) && now
    }, "the agent's answer", 240)
    if (all.at(-1).lifecycle !== "completed") {
      throw new Error(`the agent's turn ended ${all.at(-1).lifecycle}: ${JSON.stringify(all.at(-1)).slice(-600)}`)
    }
    say(`turn ${all.length} ended after ${Math.round((Date.now() - asked) / 1000)} s`)
    return all
  }

  const word = `kiwi-${randomBytes(3).toString("hex")}`
  async function roomIsThere(when) {
    const rooms = (await rpc({ ListSessions: null })).SessionsListed.sessions
    const old = await turns()
    cell(`${when}: the Room is there`, rooms.some(entry => entry.id === room))
    cell(`${when}: the conversation is there`, JSON.stringify(old).includes(word), `${old.length} turns`)
    const replies = (await talk("Which word did I ask you to remember? Answer with that word only."))
      .filter(turn => !old.some(was => was.prompt_id === turn.prompt_id))
    cell(`${when}: the agent goes on and knows the word`, JSON.stringify(replies).includes(word))
  }

  const setsItsMemory = when => until(() => existsSync(paths.ownDropIn), "the kernel sets its MemoryMin", 60).then(
    () => cell(
      `${when}: the kernel has set its own MemoryMin`,
      property("DropInPaths") === paths.ownDropIn,
      readFileSync(paths.ownDropIn, "utf8").trim().split("\n").at(-1),
    ),
    error => cell(`${when}: the kernel has set its own MemoryMin`, false, error.message),
  )

  const deadline = setTimeout(() => {
    cell("the trial ends", false, "not within 25 minutes")
    controlPlane.stop()
    process.exit(1)
  }, 25 * 60_000)

  let installedVersion = null
  let installedKernelHash = null
  try {
    const installed = await setup("1-install")
    if (!cell("Chariox installs", installed.good, installed.detail)) return
    const first = await running()
    const since = Date.now()
    installedVersion = version()
    installedKernelHash = kernelHash()
    say(`runs: version ${installedVersion}, kernel ${installedKernelHash}`)

    await openRoom()
    await talk(`Remember this word: ${word}. Answer with OK only.`)
    await setsItsMemory("after the install")
    while (Date.now() - since < runSeconds * 1000) {
      await delay(20_000)
      await talk("Answer with OK only.")
    }
    timings.activeRunSeconds = Math.round((Date.now() - since) / 1000)
    say(`has run ${timings.activeRunSeconds} s with a Room in use, ${(await turns()).length} turns`)

    const repaired = await setup("2-repair", "--repair")
    cell("--repair works while Chariox runs", repaired.good, repaired.detail)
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
      const back = await running()
      cell("after the new install: the same machine and kernel", back.kernel === first.kernel && back.machine === first.machine)
      await roomIsThere("after the new install")
      await setsItsMemory("after the new install")
    }
  } catch (error) {
    cell("the trial runs to its end", false, error.stack?.split("\n").slice(0, 2).join(" ") ?? String(error))
  } finally {
    clearTimeout(deadline)
    controlPlane.stop()
  }

  timings.totalSeconds = Number(((Date.now() - startedAll) / 1000).toFixed(1))
  const bad = cells.filter(entry => entry.status === "bad")
  const verdict = bad.length ? "RED" : "GREEN"
  writeFileSync(join(evidence, "summary.json"), `${JSON.stringify({
    verdict,
    good: cells.length - bad.length,
    bad: bad.length,
    setupUrl,
    version: installedVersion,
    kernelHash: installedKernelHash,
    timings,
  }, null, 2)}\n`)
  say(`${verdict}: ${cells.length - bad.length} good, ${bad.length} bad in ${timings.totalSeconds} s${bad.length ? ` (${bad.map(entry => entry.name).join("; ")})` : ""}`)
  process.exit(bad.length ? 1 : 0)
}

const isEntrypoint = Boolean(import.meta.main)
  || (Boolean(process.argv[1]) && resolve(process.argv[1]) === fileURLToPath(import.meta.url))

if (isEntrypoint) {
  const parsed = parseArgs(process.argv.slice(2))
  if (parsed.help) {
    console.log("Usage: setup-lifecycle --setup URL --evidence DIR [--run-seconds 180]")
    process.exit(0)
  }
  await runLifecycle(parsed)
}
