// Private real kernels, encrypted relay, provider account enrollment and shipped TUI.
import assert from "node:assert/strict"
import { spawn, spawnSync, execFileSync } from "node:child_process"
import { createHash, createHmac, randomBytes, randomUUID } from "node:crypto"
import { existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, writeFileSync, rmSync } from "node:fs"
import { createServer, createConnection } from "node:net"
import { join, resolve } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { LocalIpcClient } from "../../packages/kernel-client/dist/ipc.js"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { startOwnerCloud } from "./local-owner-cloud.test-support.mjs"

export async function until(check, label, timeout = 120000) {
  const end = Date.now() + timeout
  while (Date.now() < end) { if (await check()) return; await delay(500) }
  throw new Error(`timeout: ${label}`)
}
async function freePort() {
  const server = createServer()
  await new Promise(r => server.listen(0, "127.0.0.1", r))
  const port = server.address().port
  await new Promise(r => server.close(r))
  return port
}
export function detectDriverUnit(cgroupText) {
  const line = String(cgroupText ?? "").split("\n").find(l => l.includes("::")) ?? String(cgroupText ?? "").trim()
  const pathPart = line.replace(/^[^:]*:[^:]*:/, "").trim()
  const segments = pathPart.split("/").filter(Boolean)
  for (let i = segments.length - 1; i >= 0; i--) {
    if (/\.(service|scope)$/.test(segments[i])) return segments[i]
  }
  return null
}

export function buildScopeLaunchArgs({ scope, slice, driverUnit, binary, args }) {
  const cmd = ["--scope", "--quiet", "--collect"]
  if (slice) cmd.push(`--slice=${slice}`)
  cmd.push("-p", "TimeoutStopSec=5")
  if (driverUnit) {
    cmd.push("-p", `PartOf=${driverUnit}`, "-p", `BindsTo=${driverUnit}`)
  }
  cmd.push(`--unit=${scope}`, binary, ...args)
  return cmd
}

function parseSystemctlShow(stdout) {
  const props = {}
  for (const line of String(stdout ?? "").split("\n")) {
    const idx = line.indexOf("=")
    if (idx > 0) props[line.slice(0, idx).trim()] = line.slice(idx + 1).trim()
  }
  return props
}

function verifyUnitStopped(unit, runSystemctl) {
  const stop = runSystemctl(["stop", unit])
  const show = runSystemctl(["show", "--property=ActiveState", "--property=LoadState", unit])
  const props = parseSystemctlShow(show.stdout)
  const loadState = props.LoadState ?? ""
  const activeState = props.ActiveState ?? ""
  const showOk = !show.error && show.status === 0 && loadState.length > 0 && activeState.length > 0
  const stopErrored = Boolean(stop.error)
  // A collected unit returns LoadState=not-found / ActiveState=inactive even if `stop` returned 5 (not loaded).
  const confirmedGone = showOk && !stopErrored && (loadState === "not-found" || activeState === "inactive" || activeState === "failed")
  const reason = confirmedGone
    ? "stopped"
    : stopErrored ? `stop error: ${stop.error.message ?? stop.error}`
    : show.error ? `show error: ${show.error.message ?? show.error}`
    : show.status !== 0 ? `show failed (exit ${show.status}): ${String(show.stderr ?? "").trim()}`
    : `unit still ${activeState || "unknown"} (load=${loadState || "unknown"}, stop_exit=${stop.status})`
  return {
    unit,
    confirmedStopped: confirmedGone,
    stopStatus: stop.status ?? null,
    showStatus: show.status ?? null,
    loadState,
    activeState,
    reason,
  }
}

export function stopAndVerifyScopes(scopes, { slice = null, runSystemctl = (args) => spawnSync("systemctl", args, { encoding: "utf8" }) } = {}) {
  const units = [...scopes, ...(slice ? [slice] : [])]
  const details = units.map(unit => verifyUnitStopped(unit, runSystemctl))
  const unresolved = details.filter(d => !d.confirmedStopped)
  const liveScopes = details.filter(d => scopes.includes(d.unit) && !d.confirmedStopped).map(d => d.unit)
  return { liveScopes, unresolved, details }
}

export function finalizeTeardownState({ root, scopes, slice, runSystemctl, removeRoot = dir => rmSync(dir, { recursive: true, force: true }) }) {
  const teardown = stopAndVerifyScopes(scopes, { slice, runSystemctl })
  if (teardown.unresolved.length > 0) {
    const names = teardown.unresolved.map(u => `${u.unit} (${u.reason})`).join(", ")
    const error = new Error(`Refusing to remove ${root}: unresolved systemd units: ${names}`)
    return { teardown, stateRemoved: false, error }
  }
  removeRoot(root)
  return { teardown, stateRemoved: !existsSync(root), error: null }
}

export async function createDrill(flags, { captureLedgers = true, kernelEnvironment = {}, copyClaudeAccount = true, accounts = true, cloudFault } = {}) {
  const required = key => { assert(flags.get(key), `${key} is required`); return resolve(flags.get(key)) }
  const stateRoot = required("--state-root"), evidence = required("--evidence-dir")
  assert(stateRoot.startsWith("/root/.chariox/dev/"))
  mkdirSync(stateRoot, { recursive: true, mode: 0o700 }); mkdirSync(evidence, { recursive: true })
  const root = mkdtempSync(join(stateRoot, "ao-")), processes = [], clients = [], steps = []
  const source = execFileSync("git", ["rev-parse", "HEAD"]).toString().trim()
  const record = (name, data = {}) => {
    steps.push({ at: new Date().toISOString(), name, ...data })
    writeFileSync(join(evidence, "steps.json"), JSON.stringify(steps, null, 2))
    console.log(name, JSON.stringify(data).slice(0, 300))
  }
  const save = (name, value) => writeFileSync(join(evidence, name), JSON.stringify(value, null, 2))
  const env = { PATH: process.env.PATH, NODE_OPTIONS: "--max-old-space-size=3072", IS_SANDBOX: "1", SHELL: "/bin/bash" }
  // Each started process runs in its own transient scope (systemd-run --scope execs it in place, so the
  // handle is the process itself). Cleanup stops the scopes: everything a process left behind ends with
  // its scope, and no PID is ever signalled from a process listing.
  const scopes = []
  const slice = `drill-${process.pid}-${randomBytes(3).toString("hex")}.slice`
  const driverUnit = detectDriverUnit(existsSync("/proc/self/cgroup") ? readFileSync("/proc/self/cgroup", "utf8") : "")
  const stopCommand = `systemctl stop ${slice}`
  record("drill-slice", { slice, driverUnit, stopCommand })
  function start(binary, args, extra, label, cwd) {
    const fd = openSync(join(evidence, `${label}.log`), "a", 0o600)
    const scope = `drill-${process.pid}-${label}-${scopes.length + 1}.scope`
    const child = spawn("systemd-run", buildScopeLaunchArgs({ scope, slice, driverUnit, binary, args }), { env: { ...env, ...extra }, cwd, stdio: ["ignore", fd, fd] })
    assert(Number.isSafeInteger(child.pid) && child.pid > 1)
    scopes.push(scope); processes.push(child); record("started", { label, pid: child.pid, scope, slice, driverUnit }); return child
  }
  let cloud, tui
  const cleanup = async () => {
    // Evidence capture may fail (a full volume, an unreadable ledger); teardown runs anyway.
    try {
    for (const name of captureLedgers ? ["a", "b"] : []) {
      const db = join(root, name, "chariox/history/operational.db")
      if (existsSync(db)) save(`public-history-${name}.json`, JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", db, "SELECT sequence,session_id,agent_id,kind,text,document_json FROM public_history ORDER BY sequence"]).toString() || "[]"))
      const stateDb = join(root, name, "chariox/state.db")
      if (existsSync(stateDb)) save(`all-inbox-${name}.json`, JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", stateDb, "SELECT payload FROM agent_inbox ORDER BY sequence"]).toString() || "[]").map(r => JSON.parse(r.payload)))
    }
    } finally {
    if (tui) { await tui.send("exit").catch(() => {}); tui.socket.destroy() }
    for (const c of clients) await c.close().catch(() => {})
    for (const p of processes.toReversed()) {
      if (p.exitCode !== null || p.signalCode !== null) continue
      p.kill("SIGTERM")
      try { await until(() => p.exitCode !== null || p.signalCode !== null, `exit ${p.pid}`, 15000) }
      catch { p.kill("SIGKILL"); await until(() => p.exitCode !== null || p.signalCode !== null, `kill ${p.pid}`, 5000) }
    }
    cloud?.closeAllConnections(); cloud?.close()
    const finalized = finalizeTeardownState({ root, scopes, slice })
    record("cleanup", {
      stateRemoved: finalized.stateRemoved,
      liveChildren: processes.filter(p => p.exitCode === null && p.signalCode === null).map(p => p.pid),
      liveScopes: finalized.teardown.liveScopes,
      unresolvedScopes: finalized.teardown.unresolved,
      slice,
      stopCommand,
    })
    if (finalized.error) throw finalized.error
    }
  }
  try {
    const secret = randomBytes(32).toString("base64url"), realm = `ao-${randomUUID()}`
    const token = (subject, kind, actions, thumbprint, targets) => {
      const h = Buffer.from(JSON.stringify({ alg: "HS256", typ: "JWT" })).toString("base64url")
      const b = Buffer.from(JSON.stringify({ iss: realm, sub: subject, subject_kind: kind, realm_id: realm, allowed_actions: actions, allowed_targets: targets ?? null, ...(thumbprint ? { public_key_thumbprint: thumbprint } : {}), iat: Math.floor(Date.now()/1000)-1, exp: Math.floor(Date.now()/1000)+7200, jti: randomUUID(), user_id: "local" })).toString("base64url")
      return `${h}.${b}.${createHmac("sha256", secret).update(`${h}.${b}`).digest("base64url")}`
    }
    const relayPort = await freePort()
    const startRelay = () => start(required("--relay-binary"), [], { CHARIOX_RELAY_HOST: "127.0.0.1", CHARIOX_RELAY_PORT: String(relayPort), CHARIOX_RELAY_SCOPED_ISSUER: realm, CHARIOX_RELAY_SCOPED_HMAC_SECRET: secret }, "relay")
    let relayProcess = startRelay()
    // A drill may cut the relay and bring it back on the same port.
    const relay = {
      stop: async () => {
        relayProcess.kill("SIGTERM")
        await until(() => relayProcess.exitCode !== null || relayProcess.signalCode !== null, "relay stopped", 15000)
        record("relay-stopped", { pid: relayProcess.pid })
      },
      restart: () => { relayProcess = startRelay() },
      // Frozen, the relay reads nothing: what a kernel sends it waits in the socket until it dies.
      freeze: () => { relayProcess.kill("SIGSTOP"); record("relay-frozen", { pid: relayProcess.pid }) },
      kill: async () => {
        relayProcess.kill("SIGKILL")
        await until(() => relayProcess.exitCode !== null || relayProcess.signalCode !== null, "relay killed", 15000)
        record("relay-killed", { pid: relayProcess.pid })
      },
    }
    const enrolled = new Map()
    const cloudEnv = await startOwnerCloud({ token, note: record, realm, relayPort, onServer: s => { cloud = s }, onPresence: peer => enrolled.set(peer.kernelId, peer), fault: cloudFault })
    async function kernel(name) {
      const dir = join(root, name)
      for (const sub of ["chariox", "home", "tmp", "work", "logs", "history", "config", "cache", "state"]) mkdirSync(join(dir, sub), { recursive: true, mode: 0o700 })
      writeFileSync(join(dir, "chariox/config.toml"), `[credential_vault]\nbackend = "chariox_encrypted"\npath = "${dir}/chariox/vault.json"\nunlock_policy = "kernel_init"\n[state]\npath = "${dir}/chariox/state.db"\n`, { mode: 0o600 })
      const ports = await Promise.all([freePort(), freePort(), freePort(), freePort()])
      const localEnv = { ...env, ...cloudEnv, ...kernelEnvironment, HOME: join(dir,"home"), TMPDIR: join(dir,"tmp"), XDG_CONFIG_HOME: join(dir,"config"), XDG_CACHE_HOME: join(dir,"cache"), XDG_STATE_HOME: join(dir,"state"), CHARIOX_HOME: join(dir,"chariox"), CHARIOX_LOG_DIR: join(dir,"logs"), CHARIOX_SESSION_HISTORY_DIR: join(dir,"history"), CHARIOX_DAEMON_SOCKET: `/var/tmp/aod2/ao-${process.pid}-${name}.sock`, CHARIOX_DAEMON_ALIAS: `ao-${name}`, CHARIOX_MACHINE_ALIAS: `ao-machine-${name}`, CHARIOX_KERNEL_PORT: String(ports[0]), CHARIOX_MCP_PORT: String(ports[1]), CHARIOX_OPENCODE_PORT: String(ports[2]), CHARIOX_CODEX_PORT: String(ports[3]) }
      mkdirSync("/var/tmp/aod2", { recursive: true })
      let child = start(required("--kernel-binary"), [], localEnv, name)
      const url = `ws://127.0.0.1:${ports[0]}/kernel`, client = new LocalIpcClient(url, { localAuthEnvironment: localEnv, controlRequestRetryDeadlineMs: 1000 })
      clients.push(client)
      const rpc = async request => {
        const result = await client.send(request)
        if (result.Error) throw new Error(`${Object.keys(request)[0]}: ${result.Error.code}: ${result.Error.message}`)
        return result
      }
      let status
      const connected = () => until(async () => { try { status = (await rpc({ RelayStatus: null })).RelayStatus.status; return status.connected } catch { return false } }, `${name} connected`)
      await connected()
      const passphrase = randomBytes(24).toString("hex")
      await rpc({ CreateCredentialVault: { origin: { kind: "passphrase", passphrase } } })
      const unlock = () => rpc({ UnlockCredentialVault: { passphrase, duration: { kind: "until_kernel_stops" }, surface: "terminal" } })
      await unlock()
      record("kernel-ready", { name, kernel: status.daemon_id })
      // The same kernel on the same state, as after a crash or an upgrade.
      const restart = async () => {
        child.kill("SIGTERM")
        await until(() => child.exitCode !== null || child.signalCode !== null, `${name} stopped`, 30000)
        child = start(required("--kernel-binary"), [], localEnv, name)
        await connected()
        await unlock()
        record("kernel-restarted", { name })
      }
      return { dir, env: localEnv, url, client, rpc, status, passphrase, process: child, restart, start: () => start(required("--kernel-binary"), [], localEnv, name) }
    }
    const a = await kernel("a"), b = await kernel("b")
    // A drill that only needs the two paired kernels (no provider account, no Room) stops here.
    if (!accounts) return { a, b, root, evidence, record, save, cleanup, relay, slice, stopCommand }
    // OpenCode runs an account-free model: no account is linked or copied, each kernel uses its default profile.
    const provider = flags.get("--provider") ?? "codex", model = { codex: "gpt-6-luna", opencode: "opencode/big-pickle" }[provider] ?? "claude-haiku-5-5"
    const variant = provider === "opencode" ? null : "low"
    const work = join(a.dir, "work")
    execFileSync("git", ["init", "-q", "-b", "main", work])
    writeFileSync(join(work, "README.md"), "AO-PE-03 / AO-IN-02 real provider acceptance\n")
    execFileSync("git", ["-C", work, "add", "README.md"])
    execFileSync("git", ["-C", work, "-c", "user.name=drill", "-c", "user.email=drill@example.invalid", "commit", "-qm", "start"])
    const makeRoom = async (k, alias, account) => {
      const made = (await k.rpc({ CreateSession: { workspace_id: join(k.dir,"work"), worktree_id: join(k.dir,"work"), alias, agent_defaults: { provider, account_profile: account, model, effort: "low", permission_level: "yolo" } } })).SessionCreated
      const attachment = (await k.rpc({ AttachToSession: { session_id: made.session.id, client_id: "ao-driver", capability_level: "FullTerminal" } })).SessionAttached.attachment.id
      await k.client.subscribeToKernelEvents(made.session.id, attachment)
      await k.rpc({ LaunchProviderRun: { session_id: made.session.id, agent_id: made.agent.id, adapter_key: provider, provider, account_profile: account, model, variant, native_tui: false } })
      return { id: made.session.id, agent: made.agent.id, attachment }
    }
    let profile, profileB
    if (provider === "codex") {
      const link = async k => {
        const p = (await k.rpc({ LinkProviderAccountProfile: { provider, label: "ao-codex", path: required("--codex-profile-path") } })).ProviderAccountProfile.profile
        await k.rpc({ RefreshProviderAccountProfile: { provider, account_profile: p.profile_id } })
        return p.profile_id
      }
      profile = await link(a)
      const bootstrap = await makeRoom(a, "account-transfer", profile)
      const spawned = (await a.rpc({ SpawnAgent: { session_id: bootstrap.id, alias: "account-transfer-worker", provider, account_profile: profile, model, effort: "low", permission_level: "yolo", kernel_ref: b.status.daemon_id, worktree_id: join(b.dir, "work") } })).AgentSpawned.agent
      await a.rpc(submitPromptRequest(bootstrap.id, bootstrap.attachment, spawned.id, "Reply READY as your final answer. Do not use tools.", []))
      await until(async () => {
        const session = (await a.rpc({ GetSessionState: { session_id: bootstrap.id } })).SessionState.session
        const prompt = session.prompt_states?.[spawned.id]
        return !prompt?.active_prompt && !prompt?.queued_prompts?.length
      }, "Codex transfer worker settles its turn", 180000)
      const profiles = (await b.rpc({ ListProviderAccountProfiles: { provider } })).ProviderAccountProfilesListed.profiles.filter(p => p.auth_state === "authenticated")
      assert.equal(profiles.length, 1, "one selected Codex account installed through the product")
      profileB = profiles[0].profile_id
      save("account-transfer.json", { source_profile: profile, target_profile: profileB, worker: spawned.id, target_kernel: b.status.daemon_id })
      await a.rpc({ DestroyAgent: { session_id: bootstrap.id, agent_id: spawned.id } })
      record("account-transferred", { profile, profileB })
    } else if (provider === "opencode") {
      const defaultProfile = async k => (await k.rpc({ GetProviderAccountProfile: { provider, account_profile: "default" } })).ProviderAccountProfile.profile.profile_id
      profile = await defaultProfile(a); profileB = await defaultProfile(b)
    } else {
      const value = readFileSync(process.env.CLAUDE_TOKEN_FILE ?? "/root/.claude-lanes/oauth-token.chariox", "utf8").trim()
      await a.rpc({ SetProviderAccountCredential: { provider, account_profile: "default", value, overwrite: true } })
      profile = (await a.rpc({ GetProviderAccountProfile: { provider, account_profile: "default" } })).ProviderAccountProfile.profile.profile_id
      if (copyClaudeAccount) {
        await until(() => enrolled.has(b.status.daemon_id), "target enrollment")
        const target = enrolled.get(b.status.daemon_id)
        const result = await a.rpc({ CopyProviderAccountToKernel: { provider, account_profile: profile, operation_id: `ao-copy-${randomUUID()}`, target_kernel_id: target.kernelId, target_key_thumbprint: target.keyThumbprint, replace: false } })
        profileB = result.ProviderAccountCopied.receipt.account_profile
        assert(profileB)
        save("account-copy.json", result); record("account-copied", { profile, profileB })
      }
    }
    const room = await makeRoom(a, "ao-parent", profile), other = profileB ? await makeRoom(b, "ao-other", profileB) : null
    const state = async () => (await a.rpc({ GetSessionState: { session_id: room.id } })).SessionState.session
    const submit = async text => {
      if (tui) return tui.send("submit_prompt", { prompt: text })
      return a.rpc(submitPromptRequest(room.id, room.attachment, room.agent, text, []))
    }
    const db = join(a.dir, "chariox/state.db")
    const query = sql => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", db, sql]).toString() || "[]")
    if (flags.get("--tui") === "yes") {
      const sock = `/var/tmp/aod2/tui-${process.pid}.sock`, cli = resolve("apps/cli/dist/index.js")
      const quote = s => "'" + s.replaceAll("'", "'\\''") + "'"
      start("script", ["-q", "-c", ["bun", cli, "--kernel-url", a.url, "--session", room.id, "--automation-socket", sock, "--client-id", "ao-real-tui"].map(quote).join(" "), "/dev/null"], { ...a.env, TERM: "xterm-256color", COLUMNS: "120", LINES: "40", CHARIOX_TEST_TUI: "1" }, "tui", work)
      await until(() => existsSync(sock), "real TUI socket")
      const socket = createConnection(sock); socket.setEncoding("utf8")
      let id = 0, buffer = ""; const pending = new Map()
      socket.on("data", chunk => {
        buffer += chunk
        while (buffer.includes("\n")) {
          const i = buffer.indexOf("\n"), line = buffer.slice(0,i); buffer = buffer.slice(i+1)
          const r = JSON.parse(line), p = pending.get(r.id); pending.delete(r.id)
          if (p) clearTimeout(p.timeout)
          if (r.ok) p?.resolve(r.data); else p?.reject(new Error(r.error))
        }
      })
      const lost = error => { for (const p of pending.values()) { clearTimeout(p.timeout); p.reject(error) }; pending.clear() }
      socket.on("error", lost); socket.on("close", () => lost(new Error("TUI connection closed")))
      tui = { socket, send: (action, fields = {}) => new Promise((resolve, reject) => {
        const n = ++id, timeout = setTimeout(() => { pending.delete(n); reject(new Error(`TUI ${action} timed out`)) }, 30000)
        pending.set(n, { resolve, reject, timeout }); socket.write(JSON.stringify({ id: n, action, ...fields })+"\n")
      }) }
      await tui.send("ping"); save("tui-initial.json", await tui.send("snapshot")); record("tui-ready")
    }
    save("provenance.json", { source, provider, model, profile, profileB, room, other, kernelA: a.status.daemon_id, kernelB: b.status.daemon_id, kernelSha256: createHash("sha256").update(readFileSync(required("--kernel-binary"))).digest("hex"), relaySha256: createHash("sha256").update(readFileSync(required("--relay-binary"))).digest("hex"), controlPlane: "loopback owner enrollment fixture; real kernels, encrypted relay, provider CLI and account copy" })
    return { a, b, room, other, provider, model, profile, profileB, root, work, evidence, record, save, state, submit, query, cleanup, tui, relay, slice, stopCommand }
  } catch (e) { await cleanup(); throw e }
}
