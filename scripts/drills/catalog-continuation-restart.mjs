// Row 664: a promised tool-refresh continuation survives a kernel restart.
// A real agent (account-free OpenCode by default, or Codex on a linked profile) is asked to open a page in the kernel browser. It calls chariox.load_kernel_browser, which answers
// after_provider_reload ("end this turn; Chariox refreshes the tools and continues the request"), and ends its turn.
// The turn's task then waits, Working, for the continuation task-catalog:<P>. Right then (before the relaunch starts the
// continuation) the drill restarts the kernel: --mode cold stops it by its exact PID and starts it again on the same
// state; --mode hot sends SIGUSR2 to its exact PID (hot reload, same PID).
// PASS: a task-catalog:<P> turn starts after the restart, the agent answers with the page title and the task is done.
// FAIL: no continuation turn starts; the task later ends interrupted.
// Timing: a 100 ms read of the task finds the binding the moment the loader turn ends; the relaunch that runs the
// continuation starts later, so the restart lands inside that window (checked: restart-before-continuation).
// node scripts/drills/catalog-continuation-restart.mjs --kernel-binary <kernel> --state-root <~/.chariox/dev/...>
//   --evidence-dir <outside-checkout> [--provider opencode|codex] [--codex-profile-path <product CODEX_HOME>]
//   [--mode cold|hot] [--stop-signal SIGTERM|SIGKILL] [--model <model>] [--outcome-s 300]
// Task and history rows are read from the drill kernel's own state files, read-only; nothing is written to them.
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"
import { formatProviderChoices, isRegisteredProvider } from "../lib/provider-registry.mjs"

const { flags, need } = drillFlags(process.argv)
const binary = need("--kernel-binary"), stateRoot = need("--state-root"), evidence = need("--evidence-dir")
const provider = flags.get("--provider") ?? "opencode"
if (!isRegisteredProvider(provider)) throw new Error(`--provider must be one of ${formatProviderChoices()}`)
const codexProfilePath = provider === "codex" ? need("--codex-profile-path") : null
const mode = flags.get("--mode") ?? "cold"
if (!["cold", "hot"].includes(mode)) throw new Error("--mode must be cold or hot")
const stopSignal = flags.get("--stop-signal") ?? "SIGTERM"
if (!["SIGTERM", "SIGKILL"].includes(stopSignal)) throw new Error("--stop-signal must be SIGTERM or SIGKILL")
const model = flags.get("--model") ?? (provider === "codex" ? "gpt-6-luna" : "opencode/big-pickle")
const variant = provider === "codex" ? "low" : null
const outcomeMs = Number(flags.get("--outcome-s") ?? 300) * 1000
const request = "open https://example.com in the kernel browser and tell me its title"
const title = "Example Domain"

const sql = (db, query) => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", db, query], { maxBuffer: 64_000_000 }).toString() || "[]")
const checks = []
function check(k, id, passed, detail) {
  checks.push({ id, status: passed ? "PASS" : "FAIL", detail })
  writeFileSync(join(evidence, "verdict.json"), JSON.stringify({ mode, stop_signal: stopSignal, provider, model, checks }, null, 2) + "\n")
  k.note(id, { passed })
}

const k = await startDrillKernel({
  label: `cat664-${mode}`, binary, stateRoot, evidence,
  extraEnv: {
    CHARIOX_ROOM_AGENT_TOOLS: "1", CHARIOX_KERNEL_BROWSER_EXECUTABLE: "/usr/bin/google-chrome",
    CHARIOX_KERNEL_BROWSER_HEADLESS: "1", CHARIOX_KERNEL_BROWSER_DISPLAY: "0",
    CHARIOX_OPENCODE_BIN: process.env.CHARIOX_DRILL_OPENCODE ?? "/usr/local/bin/opencode",
  },
})
// The kernel picks its own database paths under its private home: find the ones holding the tables read here.
const located = new Map()
function database(file, table) {
  if (located.has(file)) return located.get(file)
  const walk = dir => readdirSync(dir, { withFileTypes: true }).flatMap(entry => entry.isDirectory() ? walk(join(dir, entry.name)) : entry.name === file ? [join(dir, entry.name)] : [])
  const path = walk(k.dir).find(path => sql(path, `select name from sqlite_master where name='${table}'`).length)
  if (path) located.set(file, path)
  return path
}
const tasks = agent => {
  const db = database("kernel.db", "agent_tasks")
  return db ? sql(db, "select payload from agent_tasks").map(row => JSON.parse(row.payload)).filter(t => t.agent_id === agent) : []
}
const events = agent => sql(database("operational.db", "history_events"), `select sequence, event_json from history_events where kind in ('user_prompt','provider_tool','provider_output','provider_status') order by sequence`)
  .map(row => ({ sequence: row.sequence, ...JSON.parse(row.event_json) })).filter(e => !agent || e.agent_id === agent)
const turnsOf = list => [...new Set(list.map(e => e.prompt_id).filter(Boolean))]
const logLines = pattern => {
  const found = []
  const walk = dir => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name)
      if (entry.isDirectory()) walk(path)
      else for (const line of readFileSync(path, "utf8").split("\n")) if (pattern.test(line)) found.push(line.slice(0, 2000))
    }
  }
  if (existsSync(join(k.dir, "logs"))) walk(join(k.dir, "logs"))
  return found
}

let room, agent, exitCode = 0
async function attach() {
  const attached = (await k.rpc({ AttachToSession: { session_id: room, client_id: "cat664-owner", capability_level: "FullTerminal" } })).SessionAttached.attachment.id
  await k.client.subscribeToKernelEvents(room, attached)
  return attached
}
try {
  k.note("binary", { sha256: createHash("sha256").update(readFileSync(binary)).digest("hex"), mode, stop_signal: stopSignal, provider, model })
  let profile
  if (provider === "codex") {
    profile = (await k.rpc({ LinkProviderAccountProfile: { provider, label: "cat664", path: codexProfilePath } })).ProviderAccountProfile.profile.profile_id
    await k.rpc({ RefreshProviderAccountProfile: { provider, account_profile: profile } })
  } else {
    profile = (await k.rpc({ GetProviderAccountProfile: { provider, account_profile: "default" } })).ProviderAccountProfile.profile.profile_id
  }
  const work = join(k.dir, "work", "cat664")
  mkdirSync(work, { recursive: true })
  const made = (await k.rpc({ CreateSession: { workspace_id: work, worktree_id: work, alias: "cat664", agent_defaults: { provider, account_profile: profile, model, effort: "low", permission_level: "yolo" } } })).SessionCreated
  room = made.session.id; agent = made.agent.id
  const attached = await attach()
  await k.rpc({ LaunchProviderRun: { session_id: room, agent_id: agent, adapter_key: provider, provider, account_profile: profile, model, variant, native_tui: false } })
  await k.rpc(submitPromptRequest(room, attached, agent, request, []))
  const submittedAt = Date.now()
  k.note("request-submitted", { room, agent, request })

  // The loader turn has ended and bound its task to the continuation: restart now, before the relaunch runs it.
  let bound
  const boundEnd = Date.now() + 300000
  while (!bound && Date.now() < boundEnd) {
    bound = tasks(agent).find(t => t.state === "working" && !t.wait && t.pending_prompt_id === `task-catalog:${t.prompt_id}`)
    const ended = tasks(agent).find(t => t.state !== "working" && t.state !== "waiting")
    if (ended && !bound) throw new Error(`the loader turn's task ended without a continuation: ${JSON.stringify(ended)}`)
    if (!bound) await delay(100)
  }
  if (!bound) throw new Error("the agent never ended its loader turn on a promised continuation")
  const boundAt = Date.now()
  const continuation = bound.pending_prompt_id
  const isContinuation = prompt => prompt === continuation || prompt?.startsWith("task-catalog:")
  const startedBefore = turnsOf(events(agent)).some(isContinuation)
  k.note("loader-turn-bound", { task: bound, after_submit_ms: boundAt - submittedAt, continuation_started_before_restart: startedBefore })
  writeFileSync(join(evidence, "task-at-restart.json"), JSON.stringify(bound, null, 2))
  const oldPid = k.pid
  const restartAt = Date.now()
  if (mode === "cold") {
    await k.coldRestart(stopSignal)
  } else {
    process.kill(oldPid, "SIGUSR2")
    // The same PID answers again once the replaced program is up; give the old one time to stop answering first.
    await delay(2000)
    await until(async () => { try { return !!(await k.rpc({ RelayStatus: null })).RelayStatus } catch { return false } }, "kernel back after the hot reload", 180000)
  }
  const backAt = Date.now()
  k.note("kernel-restarted", { mode, old_pid: oldPid, new_pid: k.pid, stop_after_bind_ms: restartAt - boundAt, back_after_ms: backAt - restartAt })
  check(k, "restart-before-continuation", !startedBefore, { continuation, started_before: startedBefore })
  await attach().catch(error => k.note("owner-reattach-failed", { message: error.message }))

  // The outcome: the continuation turn runs and the task ends done, or the task ends without it.
  let task
  await until(async () => {
    task = tasks(agent).find(t => t.task_id === bound.task_id)
    return task && task.state !== "working" && task.state !== "waiting"
  }, "the task ends", outcomeMs).catch(() => {})
  const all = events(agent)
  const continued = all.filter(e => isContinuation(e.prompt_id))
  const firstContinued = continued.reduce((min, e) => Math.min(min, e.timestamp_ms), Infinity)
  const answer = continued.filter(e => e.kind === "provider_output" && typeof e.content === "string").map(e => e.content).join("")
  k.note("outcome", { task, continuation_events: continued.length, continuation_first_ms_after_restart: Number.isFinite(firstContinued) ? firstContinued - restartAt : null })
  check(k, "continuation-turn-after-restart", continued.length > 0, { continuation, prompts: turnsOf(continued), events: continued.length })
  check(k, "agent-answers-the-title", answer.includes(title), { answer: answer.slice(-1500) })
  check(k, "task-done", task?.state === "done", { task })
  writeFileSync(join(evidence, "agent-tasks.json"), JSON.stringify(tasks(agent), null, 2))
  writeFileSync(join(evidence, "history-events.json"), JSON.stringify(all, null, 2))
  writeFileSync(join(evidence, "history-turns.json"), JSON.stringify(turnsOf(all).map(prompt => {
    const rows = all.filter(e => e.prompt_id === prompt)
    return { prompt_id: prompt, rows: rows.length, kinds: [...new Set(rows.map(e => e.kind))], first_sequence: rows[0].sequence, last_sequence: rows.at(-1).sequence }
  }), null, 2))
  const outline = await k.rpc({ GetSessionHistoryOutline: { session_id: room, agent_ids: [agent], latest_prompt_count: 10, include_prefetched_content: true } }).catch(error => ({ error: error.message }))
  writeFileSync(join(evidence, "history-outline.json"), JSON.stringify(outline, null, 2))
  writeFileSync(join(evidence, "continuation-log-lines.txt"), logLines(/catalog|continuation|reload|recovery|Interrupted/i).join("\n") + "\n")
  if (checks.some(c => c.status === "FAIL")) exitCode = 1
} catch (error) {
  k.note("failure", { message: error.message })
  exitCode = 2
} finally {
  if (room) await k.rpc({ EndSession: { session_id: room } }).catch(error => k.note("session-cleanup-failed", { message: error.message }))
  await k.stop()
  k.note("cleanup-finished", { state_removed: !existsSync(k.dir) })
}
process.exit(exitCode)
