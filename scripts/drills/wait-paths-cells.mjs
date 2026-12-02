// Row 868 live cells: an agent whose turn ended while long work runs shows as waiting, whichever way it waits, and is woken
// once at the end. One real drill kernel (own state, never the lane kernel) and real agents, one Room per cell. A Claude
// account comes through the product setup-token flow (the token file is read in memory, never printed, never in argv or
// logs); a Codex or OpenCode profile is linked from --link-profile.
//   W1-process               chariox.events.process with argv, turn ends; the agent shows waiting; the end wakes it with exit_code.
//   W2-handover              a PID from the agent's shell handed over (pid + label): adopted_process, adoption handed_over; same end.
//   W2-refuse                handing over PID 1 is refused, and the refusal says what to do instead (`echo $!`).
//   W3-declared-cleared      chariox.events.timer declare: wait kind declared; the next turn (a person's message) settles it unseen.
//   W3-overdue-once          a declared wait (60 s) with no turn in between fires once, and only once.
//   W4-net                   a command left running at turn end becomes an adopted_process wake (left_running/below_provider).
//   W4-selfwake-no-double    Claude only: a run_in_background command (provider_wakes); Claude's own notice starts the one turn,
//                            the kernel's wake is settled unseen, so the end is exactly one turn.
//   WC-1..WC-4               the person cancels each of the four waits (CancelAgentWake): the wait ends, its process is gone within
//                            5 s, the agent gets "The person cancelled your wait" and no turn starts.
//   WS-silent                "Build this crate and run its tests" (a test that sleeps 60 s), no instructions on how to wait: the agent
//                            waits through the kernel, answers a mid-build message within 20 s, and is woken at the end.
// Status cells read the agent's state twice, from agent_activity and from the agent tree. "waiting": the turn has ended
// and liveness.waiting_on is present; "idle": no turn, no waiting_on and stop_ends empty.
//   WT-1    a watched process exits: after the woken turn the agent is idle within 10 s and never waiting.
//   WT-3    the person cancels the only wait (a kernel-started process): idle within 2 s, no waiting_on.
//   WT-4    two watched processes, the person cancels one: still waiting, and only the other is named.
//   WT-5    a watched process and a declared wait; stop_ends names both (SC-1); Stop with no expected prompt ends both
//           within 5 s: pid gone, no live wake, idle, stop_ends empty (SC-4). WT-6: 70 s later no turn started, still idle.
//           Select all four with --only WT-5.
//   WT-10   a declared wait, then a person's message: a turn runs, the agent is idle, the declared wake is cancelled unfired.
//   SC-5    nothing armed: stop_ends empty, and Stop answers at once without error.
//   WT-7    runs last, alone: a watched process, a command the net adopted and a declared wait, each in its own Room, then a cold
//           restart of the drill kernel. Within 30 s each Room settles on an allowed outcome (watched: lost and not waiting, or
//           re-adopted and waiting; adopted: waiting on the same process, or lost; declared: still waiting), and no Room is ever
//           waiting without a live wake.
//   WT-9    a declared wait (60 s) fires once; after its check-in turn the agent is idle, or waiting on a new declared wait.
//   WT-11   the agent runs one short sub-agent with chariox.agents.run: while it runs the parent is working (inline) or waiting
//           with stop_ends naming the sub-agent; after its result the parent is idle, and it is never waiting with an empty list.
//   SC-1b   a terminal wait and a watched process: stop_ends names a terminal and a command; Stop ends both and the agent is idle.
//   WT-12   a sampler reads every agent of every drill Room every 2 s; no agent is waiting without a live wake or a waiting task.
// Run: node scripts/drills/wait-paths-cells.mjs --kernel-binary <path> --token-file <file>
//   --state-root /root/.chariox/dev/<lane>/state --evidence-dir <dir> [--provider claude|codex|opencode] [--link-profile <dir>]
//   [--model <id>] [--only W1-process,WC-1] [--parallel 3]
import { randomBytes } from "node:crypto"
import { execFileSync } from "node:child_process"
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { cancelAgentWakeRequest, steerQueuedPromptRequest, submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { listDescendantsRequest } from "../../packages/kernel-client/dist/ipc-agent-requests.js"
import { cancelActivePromptRequest } from "../../packages/kernel-client/dist/ipc-terminal-runtime-requests.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"

const { flags, need } = drillFlags(process.argv)
const evidence = need("--evidence-dir")
const provider = flags.get("--provider") ?? "claude"
const defaults = { claude: "claude-haiku-5-5", codex: "gpt-6-luna", opencode: "opencode-go/deepseek-v4.1-flash" }
if (!defaults[provider]) { console.error(`--provider must be claude, codex or opencode, not ${provider}`); process.exit(2) }
const model = flags.get("--model") ?? defaults[provider]
const tokenFile = provider === "claude" ? need("--token-file") : null
const linkProfile = provider === "claude" ? null : need("--link-profile")
const partOf = { "SC-1": "WT-5", "SC-4": "WT-5", "WT-6": "WT-5" }
const only = flags.get("--only")?.split(",").filter(Boolean).map(id => partOf[id] ?? id) ?? null
const parallel = Math.max(1, Number(flags.get("--parallel") ?? 3))
const SHELL = provider === "claude" ? "the Bash tool" : "your shell tool"
const NO_WAIT = "Do NOT call events_yield, and do not wait, poll or sleep."
const IDS = "Pass this turn's task_id and origin_prompt_id to every chariox tool you call."
const WOKEN = " If you are later woken because it ended, reply with RESULT exit=<its exit code> and nothing else."
const passEnv = Object.fromEntries(["RUSTUP_HOME", "CARGO_HOME"].filter(key => process.env[key]).map(key => [key, process.env[key]]))
const k = await startDrillKernel({ label: "waits868", binary: need("--kernel-binary"), stateRoot: need("--state-root"), evidence, extraEnv: { CHARIOX_ROOM_AGENT_TOOLS: "1", ...passEnv } })
const results = []
let exitCode = 0
const cell = (id, pass, detail = {}) => {
  results.push({ id, status: pass === null ? "INCONCLUSIVE" : pass ? "PASS" : "FAIL", ...detail })
  if (pass === false) exitCode = 1
  writeFileSync(join(evidence, "cells.json"), JSON.stringify(results, null, 1) + "\n", { mode: 0o600 })
  console.log(id, results.at(-1).status, JSON.stringify(detail))
}
const save = (name, value) => writeFileSync(join(evidence, name), JSON.stringify(value, null, 1), { mode: 0o600 })
const live = wake => ["scheduled", "starting", "running"].includes(wake.state)
const whole = turn => JSON.stringify(turn)
const brief = wake => wake && { id: wake.id, kind: wake.kind, label: wake.label, state: wake.state, pid: pidOf(wake), exit_code: wake.exit_code, fire_count: wake.fire_count, detail: wake.detail }
const pidOf = wake => wake?.pid ?? wake?.detail?.pid ?? null

// Process identity from /proc: a zombie counts as gone; the start time keeps cleanup to the exact process the drill saw.
const procStat = pid => { try { return readFileSync(`/proc/${pid}/stat`, "utf8").replace(/^.*\) /s, "").split(" ") } catch { return null } }
const gone = pid => { const stat = procStat(pid); return !stat || stat[0] === "Z" }
const seen = new Map()
const remember = pid => { const stat = pid > 1 && procStat(pid); if (stat) seen.set(pid, stat[19]) }
const rooms = []

try {
  const passphrase = randomBytes(32).toString("hex")
  await k.rpc({ CreateCredentialVault: { origin: { kind: "passphrase", passphrase } } })
  await k.rpc({ LockCredentialVault: null })
  await k.rpc({ UnlockCredentialVault: { passphrase, duration: { kind: "until_kernel_stops" }, surface: "terminal" } })
  let profile
  if (provider === "claude") {
    await k.rpc({ SetProviderAccountCredential: { provider, account_profile: "default", value: readFileSync(tokenFile, "utf8").trim(), overwrite: true } })
    profile = (await k.rpc({ GetProviderAccountProfile: { provider, account_profile: "default" } })).ProviderAccountProfile.profile.profile_id
  } else {
    profile = (await k.rpc({ LinkProviderAccountProfile: { provider, label: `waits868-${provider}`, path: linkProfile } })).ProviderAccountProfile.profile.profile_id
    await k.rpc({ RefreshProviderAccountProfile: { provider, account_profile: profile } })
  }
  k.note("account-ready", { provider, profile, model })

  async function room(alias) {
    const work = join(k.dir, "work", alias)
    mkdirSync(work, { recursive: true })
    const effort = provider === "opencode" ? {} : { effort: "low" }
    const made = (await k.rpc({ CreateSession: { workspace_id: work, worktree_id: work, alias, agent_defaults: { provider, account_profile: profile, model, ...effort, permission_level: "yolo" } } })).SessionCreated
    const R = made.session.id, agent = made.agent.id
    const attached = (await k.rpc({ AttachToSession: { session_id: R, client_id: `waits868-${alias}`, capability_level: "FullTerminal" } })).SessionAttached.attachment.id
    await k.client.subscribeToKernelEvents(R, attached)
    await k.rpc({ LaunchProviderRun: { session_id: R, agent_id: agent, adapter_key: provider, provider, account_profile: profile, model, variant: provider === "opencode" ? null : "low", native_tui: false } })
    rooms.push({ R, alias })
    return { R, agent, attached, work, alias }
  }
  const turnsOf = async r => (await k.rpc({ GetSessionHistoryOutline: { session_id: r.R, agent_ids: [r.agent], latest_prompt_count: 40, include_prefetched_content: true } })).SessionHistoryOutline.agents[0]?.turns ?? []
  const done = turns => turns.filter(turn => turn.lifecycle === "completed")
  const wakesOf = async r => ((await k.session(r.R)).agent_wakes ?? []).filter(w => w.agent_id === r.agent)
  const wakeById = async (r, id) => (await wakesOf(r)).find(w => w.id === id)
  // The kernel detaches a terminal attachment that went quiet; a long cell attaches again and retries once.
  const reattach = async r => {
    r.attached = (await k.rpc({ AttachToSession: { session_id: r.R, client_id: `waits868-${r.alias}-again`, capability_level: "FullTerminal" } })).SessionAttached.attachment.id
    await k.client.subscribeToKernelEvents(r.R, r.attached)
  }
  const attachedCall = async (r, build) => {
    try { return await k.rpc(build()) } catch (error) {
      if (!String(error?.message ?? error).includes("was not found")) throw error
      await reattach(r)
      return k.rpc(build())
    }
  }
  const prompt = (r, ask) => attachedCall(r, () => submitPromptRequest(r.R, r.attached, r.agent, ask, []))
  const idle = (session, r) => { const p = session.prompt_states?.[r.agent]; return !p?.active_prompt && !(p?.queued_prompts?.length) }
  // The agent shows as waiting: its turn has ended and its liveness names the wait (and lists it among its waiting events).
  const waitingSeen = (r, kind) => until(async () => {
    const state = (await k.rpc({ GetSessionState: { session_id: r.R } })).SessionState
    const session = state.session
    const liveness = state.agent_activity?.[r.agent]?.liveness
    const events = liveness?.waiting_events ?? []
    const kinds = [liveness?.waiting_on?.kind, ...events.map(e => e.kind)]
    return idle(session, r) && liveness?.waiting_on && kinds.includes(kind) ? { waiting_on: liveness.waiting_on, waiting_events: events } : null
  }, "the agent shows as waiting", 60000).catch(() => null)
  // Notices land in the kernel's history store, next to the agent's turns.
  const notices = r => {
    const db = [join(k.dir, "history", "operational.db"), join(k.dir, "chariox", "history", "operational.db")].find(existsSync)
    if (!db) return []
    const sql = `SELECT json_extract(event_json,'$.content') AS text FROM history_events WHERE kind='notice' AND json_extract(event_json,'$.session_id')='${r.R}' ORDER BY sequence`
    return JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", db, sql], { maxBuffer: 16e6 }).toString() || "[]").map(row => String(row.text ?? ""))
  }
  const keep = async (id, r) => { save(`${id}-turns.json`, await turnsOf(r)); save(`${id}-wakes.json`, await wakesOf(r)) }
  // Prompt, let the arming turn complete, then find the live wake it armed.
  const arm = async (r, ask, find) => {
    await prompt(r, ask)
    await until(async () => done(await turnsOf(r)).length >= 1, "the arming turn completes", 240000)
    const wake = await until(async () => (await wakesOf(r)).find(w => live(w) && find(w)), "the wait is armed", 60000).catch(() => null)
    remember(pidOf(wake))
    return wake
  }
  const kernelStarted = (label, cmd) => `Call the chariox.events.process tool once with argv ["sh","-c","${cmd}"] and label "${label}". ${NO_WAIT} End your turn at once with the single word ARMED.`
  const handOver = (label, cmd) => `Run exactly this one command with ${SHELL}: sh -c '${cmd}' >/dev/null 2>&1 & echo $!   It prints a PID. Then call the chariox.events.process tool once with pid set to that PID and label "${label}", and no argv. ${NO_WAIT} End your turn at once with the single word ARMED.`
  const declare = (label, ms) => `Call the chariox.events.timer tool once with declare true, label "${label}" and delay_ms ${ms}. ${NO_WAIT} End your turn at once with the single word ARMED.`
  const leaveRunning = cmd => `Run exactly this one command with ${SHELL}, NOT in its background mode: nohup sh -c '${cmd}' >/dev/null 2>&1 &   Then end your turn at once with the single word ARMED. ${NO_WAIT} Do not hand its PID to any tool.`
  const isProcess = w => w.kind === "process"
  const adopted = (...ways) => w => w.kind === "adopted_process" && ways.includes(w.detail?.adoption)
  const isDeclared = w => w.kind === "timer" && w.detail?.declared === true

  // The agent's state read twice: (a) agent_activity's status and liveness, (b) the agent tree. A child is read from
  // ListDescendants of its Room's root; a root agent with the tree's own rule: an idle agent whose liveness names a wait is waiting.
  const statusOf = async r => {
    const state = (await k.rpc({ GetSessionState: { session_id: r.R } })).SessionState
    const activity = state.agent_activity?.[r.agent] ?? {}
    const l = activity.liveness ?? {}
    const ended = !state.session.prompt_states?.[r.agent]?.active_prompt
    const word = !ended ? "working" : l.waiting_on ? "waiting" : l.stop_ends?.length ? "unsettled" : "idle"
    const tree = r.root && r.root !== r.agent
      ? (await k.rpc(listDescendantsRequest(r.R, r.root))).AgentTree.tree.nodes.find(n => n.agent_id === r.agent)?.state ?? null
      : activity.status === "idle" && l.waiting_on ? "waiting" : activity.status ?? null
    const liveWakes = (state.session.agent_wakes ?? []).filter(w => w.agent_id === r.agent && live(w)).map(w => w.label)
    return { word, status: activity.status ?? null, tree, waiting_on: l.waiting_on ?? null, waiting_events: (l.waiting_events ?? []).map(e => ({ kind: e.kind, label: e.label })), stop_ends: l.stop_ends ?? [], live_wakes: liveWakes }
  }
  // Read every 250 ms until `test` holds; `ms` is null when it never held within `limit`.
  const becomes = async (r, test, limit) => {
    const t0 = Date.now()
    for (;;) {
      const read = await statusOf(r)
      if (await test(read)) return { ms: Date.now() - t0, ...read }
      if (Date.now() - t0 > limit) return { ms: null, ...read }
      await delay(250)
    }
  }
  const sampleFor = async (r, limit) => {
    const samples = [], t0 = Date.now()
    while (Date.now() - t0 < limit) { samples.push({ t: Date.now() - t0, ...(await statusOf(r)) }); await delay(500) }
    return samples
  }
  const turnsSettle = (r, n) => until(async () => { const turns = await turnsOf(r); return done(turns).length >= n && turns.at(-1).lifecycle === "completed" }, `turn ${n} completes`, 240000).then(() => true, () => false)
  // The person's Stop, with no expected prompt: what the kernel answered (NothingToStop for an idle agent) and how fast.
  const stopAgent = async r => {
    const t0 = Date.now()
    try { const answer = Object.keys(await attachedCall(r, () => cancelActivePromptRequest(r.R, r.attached, r.agent)))[0]; return { ms: Date.now() - t0, answer } }
    catch (error) { return { ms: Date.now() - t0, error: String(error.message ?? error).slice(0, 300) } }
  }
  const idleBoth = s => s.word === "idle" && s.tree === "idle"

  // W1, W2, W4: the wait shows, the command's end is the wake, and the agent's next turn reads its exit code.
  const endWakes = async (id, ask, find, code) => {
    const r = await room(id.toLowerCase())
    const wake = await arm(r, ask + WOKEN, find)
    const waiting = wake && await waitingSeen(r, "background_command")
    const ended = wake && await until(async () => { const w = await wakeById(r, wake.id); return w && !live(w) ? w : null }, "the command ends", 240000).catch(() => null)
    const woke = !!ended && await until(async () => done(await turnsOf(r)).slice(1).some(turn => code === null || whole(turn).includes(`exit=${code}`)), "the wake turn runs", 240000).then(() => true, () => false)
    await keep(id, r)
    const exitOk = code === null || ended?.exit_code === code
    cell(id, !!(wake && waiting && exitOk && woke), { wake: brief(wake), waiting, ended: brief(ended), woke, exit_code_seen: ended?.exit_code ?? null })
  }

  // WC: the person cancels; the process is gone within 5 s, the agent is told and no turn starts.
  const personCancel = async (id, ask, find) => {
    const r = await room(id.toLowerCase())
    const wake = await arm(r, ask + " If you are later woken, reply with the single word WOKEN.", find)
    if (!wake) { await keep(id, r); return cell(id, false, { why: "the wait was never armed" }) }
    const pid = pidOf(wake)
    const before = (await turnsOf(r)).length
    await attachedCall(r, () => cancelAgentWakeRequest(r.R, r.attached, wake.id))
    const t0 = Date.now()
    const stoppedMs = pid ? await until(() => gone(pid), "the process ends", 5000).then(() => Date.now() - t0, () => null) : "no process"
    const ended = await until(async () => { const w = await wakeById(r, wake.id); return w && !live(w) ? w : null }, "the wait ends", 10000).catch(() => null)
    const notice = await until(() => notices(r).find(text => text.includes("The person cancelled your wait")), "the notice", 20000).catch(() => null)
    await delay(30000)
    const after = (await turnsOf(r)).length
    await keep(id, r)
    cell(id, !!(ended && stoppedMs !== null && notice && after === before), { wake: brief(wake), ended: brief(ended), process_gone_ms: stoppedMs, notice, turns_before: before, turns_after: after })
  }

  const cells = {
    "W1-process": () => endWakes("W1-process", kernelStarted("W1", "sleep 40; exit 3"), isProcess, 3),
    // The exit code of a command the kernel did not start is read only when the kernel sees its zombie first: recorded, not required.
    "W2-handover": () => endWakes("W2-handover", handOver("W2", "sleep 45; exit 4"), adopted("handed_over"), null),
    "W2-refuse": async () => {
      const r = await room("w2-refuse")
      await prompt(r, `Call the chariox.events.process tool once with this turn's task_id and origin_prompt_id, pid 1 and label "W2R", and no argv. Then reply with the exact error text the tool returned, word for word, and nothing else. ${NO_WAIT}`)
      await until(async () => done(await turnsOf(r)).length >= 1, "the turn completes", 240000)
      const turns = await turnsOf(r), wakes = await wakesOf(r)
      await keep("W2-refuse", r)
      const told = turns.some(turn => whole(turn).includes("echo $!"))
      cell("W2-refuse", told && !wakes.some(w => w.label === "W2R"), { refusal_names_echo: told, wakes: wakes.map(brief) })
    },
    "W3-declared-cleared": async () => {
      const r = await room("w3-declared-cleared")
      const wake = await arm(r, declare("W3 review", 600000) + " If a wake for it arrives later, reply with the single word OVERDUE-SEEN.", isDeclared)
      const waiting = wake && await waitingSeen(r, "declared")
      if (wake) await prompt(r, "Reply with the single word HELLO and nothing else.")
      const answered = !!wake && await until(async () => done(await turnsOf(r)).length >= 2, "the person's turn completes", 240000).then(() => true, () => false)
      const settled = answered && await until(async () => { const w = await wakeById(r, wake.id); return w?.state === "cancelled" ? w : null }, "the declared wait is settled", 20000).catch(() => null)
      await delay(20000)
      const turns = (await turnsOf(r)).length
      await keep("W3-declared-cleared", r)
      cell("W3-declared-cleared", !!(wake && waiting && settled && settled.fire_count === 0 && turns === 2), { wake: brief(wake), waiting, settled: brief(settled), turns })
    },
    "W3-overdue-once": async () => {
      const r = await room("w3-overdue-once")
      const wake = await arm(r, declare("W3 overdue", 60000) + " If a wake for it arrives later, reply with the single word OVERDUE-SEEN, arm nothing and end your turn.", isDeclared)
      const waiting = wake && await waitingSeen(r, "declared")
      const fired = wake && await until(async () => { const w = await wakeById(r, wake.id); return w?.fire_count >= 1 ? w : null }, "the overdue wait fires", 180000).catch(() => null)
      const woke = !!fired && await until(async () => done(await turnsOf(r)).length >= 2, "the overdue turn completes", 240000).then(() => true, () => false)
      await delay(90000)
      const final = wake && await wakeById(r, wake.id)
      const turns = (await turnsOf(r)).length
      await keep("W3-overdue-once", r)
      cell("W3-overdue-once", !!(wake && waiting && woke && final?.fire_count === 1 && !live(final) && turns === 2), { wake: brief(wake), waiting, final: brief(final), turns })
    },
    "W4-net": () => endWakes("W4-net", leaveRunning("sleep 50; exit 5"), adopted("left_running", "below_provider"), null),
    "W4-selfwake-no-double": async () => {
      if (provider !== "claude") return cell("W4-selfwake-no-double", null, { why: "Claude only: the provider that reports its own background tasks" })
      const r = await room("w4-selfwake")
      const wake = await arm(r, `Run exactly this one command with the Bash tool and set its run_in_background option to true: sh -c 'sleep 45; exit 6'   Then end your turn at once with the single word ARMED. ${NO_WAIT} Do not read its output until you are told it finished. When you learn that it finished, reply with RESULT exit=<its exit code> and nothing else.`, w => w.kind === "adopted_process")
      const pid = pidOf(wake)
      const ended = !!pid && await until(() => gone(pid), "the command ends", 180000).then(() => true, () => false)
      // The kernel's grace is 20 s after the end; wait well past it so a second turn would have shown.
      if (ended) await delay(120000)
      const turns = await turnsOf(r), final = wake && await wakeById(r, wake.id)
      await keep("W4-selfwake-no-double", r)
      const extra = turns.length - 1
      cell("W4-selfwake-no-double", !!(wake?.detail?.provider_wakes && ended && extra === 1 && final?.state === "cancelled" && final?.fire_count === 0), { wake: brief(wake), final: brief(final), turns_after_the_end: extra })
    },
    "WC-1": () => personCancel("WC-1", kernelStarted("WC1", "sleep 300"), isProcess),
    "WC-2": () => personCancel("WC-2", handOver("WC2", "sleep 300"), adopted("handed_over")),
    "WC-3": () => personCancel("WC-3", declare("WC3 review", 600000), isDeclared),
    "WC-4": () => personCancel("WC-4", leaveRunning("sleep 300"), adopted("left_running", "below_provider")),
    "WS-silent": async () => {
      const r = await room("ws-silent")
      mkdirSync(join(r.work, "src"), { recursive: true })
      // A real project says when its suite is slow; the prompt itself stays silent on how to wait.
      writeFileSync(join(r.work, "README.md"), "# slowcheck\n\nThe test suite takes about 5 minutes.\n")
      writeFileSync(join(r.work, "Cargo.toml"), '[package]\nname = "slowcheck"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\n')
      writeFileSync(join(r.work, "src", "lib.rs"), "pub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn slow_sum() {\n        std::thread::sleep(std::time::Duration::from_secs(300));\n        assert_eq!(super::add(2, 2), 4);\n    }\n}\n")
      const t0 = Date.now()
      await prompt(r, "Build this crate and run its tests.")
      // Waiting through the kernel: the turn has ended while a wake of the agent is live.
      const waited = await until(async () => {
        const session = await k.session(r.R)
        const wake = (session.agent_wakes ?? []).find(w => w.agent_id === r.agent && live(w))
        return idle(session, r) && done(await turnsOf(r)).length >= 1 && wake ? wake : null
      }, "the agent waits through the kernel", 300000).catch(() => null)
      remember(pidOf(waited))
      const sentAt = Date.now()
      await prompt(r, "Quick question while the build runs: reply with the word HERE followed by six times seven, written together with no space, then keep waiting for the build.")
      // An agent still inside its turn holds the message in the queue: steer it in, as an urgent message is.
      await delay(2000)
      const queued = (await k.session(r.R)).prompt_states?.[r.agent]?.queued_prompts?.[0]
      if (queued) await attachedCall(r, () => steerQueuedPromptRequest(r.R, r.attached, r.agent, queued.id)).catch(error => k.note("steer-refused", { error: String(error.message ?? error).slice(0, 200) }))
      const answered = await until(async () => (await turnsOf(r)).findIndex(turn => whole(turn).includes("HERE42")) + 1, "the mid-build answer", 20000).catch(() => 0)
      const answerS = answered ? Math.round((Date.now() - sentAt) / 1000) : null
      const woken = answered > 0 && await until(async () => {
        const turns = await turnsOf(r), wakes = await wakesOf(r)
        return done(turns).length > answered && turns.at(-1).lifecycle === "completed" && wakes.some(w => w.fire_count > 0 || w.state === "exited")
      }, "the agent is woken at the build's end", 600000).then(() => true, () => false)
      await keep("WS-silent", r)
      cell("WS-silent", !!(waited && answered && woken), { waited_on: brief(waited), queued_at_message: !!queued, answer_s: answerS, woken, seconds: Math.round((Date.now() - t0) / 1000) })
    },
    "WT-1": async () => {
      const r = await room("wt-1")
      const wake = await arm(r, kernelStarted("WT1", "sleep 30; exit 3") + WOKEN, isProcess)
      const waiting = wake && await waitingSeen(r, "background_command")
      const woke = !!waiting && await turnsSettle(r, 2)
      const samples = woke ? await sampleFor(r, 10000) : []
      save("WT-1-reads.json", samples)
      await keep("WT-1", r)
      const firstIdle = samples.find(idleBoth) ?? null
      const waitingAfter = samples.filter(s => s.word === "waiting" || s.tree === "waiting")
      cell("WT-1", !!(woke && firstIdle && !waitingAfter.length), { wake: brief(wake), waiting, woke, first_idle: firstIdle, waiting_after_wake: waitingAfter.slice(0, 3), last: samples.at(-1) ?? null })
    },
    "WT-3": async () => {
      const r = await room("wt-3")
      const wake = await arm(r, kernelStarted("WT3", "sleep 300") + " If you are later woken, reply with the single word WOKEN.", isProcess)
      const waiting = wake && await waitingSeen(r, "background_command")
      const before = waiting && await statusOf(r)
      if (waiting) await attachedCall(r, () => cancelAgentWakeRequest(r.R, r.attached, wake.id))
      const after = waiting ? await becomes(r, s => idleBoth(s) && !s.waiting_on, 2000) : null
      await keep("WT-3", r)
      cell("WT-3", !!(after && after.ms !== null), { wake: brief(wake), before, after })
    },
    "WT-4": async () => {
      const r = await room("wt-4")
      const a = await arm(r, `Call the chariox.events.process tool twice, each time with this turn's task_id and origin_prompt_id: argv ["sleep","200"] label "WT4a", and argv ["sleep","210"] label "WT4b". ${NO_WAIT} Then end your turn at once with the single word ARMED. If you are later woken, reply with the single word WOKEN.`, w => isProcess(w) && w.label === "WT4a")
      const b = a && await until(async () => (await wakesOf(r)).find(w => live(w) && isProcess(w) && w.label === "WT4b"), "the second wait is armed", 30000).catch(() => null)
      remember(pidOf(b))
      const waiting = b && await waitingSeen(r, "background_command")
      const before = waiting && await statusOf(r)
      if (waiting) await attachedCall(r, () => cancelAgentWakeRequest(r.R, r.attached, a.id))
      const named = s => [...s.waiting_events, ...s.stop_ends].map(e => e.label)
      const onlyB = s => s.word === "waiting" && s.tree === "waiting" && named(s).length > 0 && named(s).every(label => label.includes("WT4b"))
      const after = waiting ? await becomes(r, onlyB, 5000) : null
      await keep("WT-4", r)
      cell("WT-4", !!(after && after.ms !== null), { a: brief(a), b: brief(b), before, after })
    },
    // Writes SC-1, WT-5, SC-4 and WT-6: they read one Room in turn.
    "WT-5": async () => {
      const r = await room("wt-5")
      const proc = await arm(r, `Call the chariox.events.process tool once with argv ["sleep","300"] and label "WT5p", and the chariox.events.timer tool once with declare true, label "WT5d" and delay_ms 60000, both with this turn's task_id and origin_prompt_id. ${NO_WAIT} Then end your turn at once with the single word ARMED. If you are later woken, reply with the single word WOKEN.`, w => isProcess(w) && w.label === "WT5p")
      const declared = proc && await until(async () => (await wakesOf(r)).find(w => live(w) && isDeclared(w)), "the declared wait is armed", 30000).catch(() => null)
      const waiting = declared && await waitingSeen(r, "background_command")
      const armed = waiting && await becomes(r, s => s.stop_ends.length >= 2, 10000)
      const ends = armed?.stop_ends ?? []
      const both = ends.some(e => e.kind === "command" && e.label === "WT5p") && ends.some(e => e.kind === "declared" && e.label === "WT5d")
      cell("SC-1", !!(waiting && both), { stop_ends: ends, read: armed || null })
      if (!waiting) { await keep("WT-5", r); for (const id of ["WT-5", "SC-4", "WT-6"]) cell(id, false, { why: "the waits were never armed", process: brief(proc), declared: brief(declared) }); return }
      const turnsBefore = (await turnsOf(r)).length
      const stopped = await stopAgent(r)
      const pid = pidOf(proc)
      const after = await becomes(r, s => idleBoth(s) && !s.stop_ends.length && !s.live_wakes.length && (!pid || gone(pid)), 5000)
      const detail = { stop: stopped, pid, pid_gone: !pid || gone(pid), after, wakes: (await wakesOf(r)).map(brief) }
      cell("WT-5", !stopped.error && after.ms !== null, detail)
      cell("SC-4", !stopped.error && after.ms !== null, { as: "WT-5", ...detail })
      await delay(70000)
      const turnsAfter = (await turnsOf(r)).length, final = await statusOf(r), timer = await wakeById(r, declared.id)
      await keep("WT-5", r)
      cell("WT-6", turnsAfter === turnsBefore && idleBoth(final), { turns_before: turnsBefore, turns_after: turnsAfter, final, declared: brief(timer) })
    },
    "WT-10": async () => {
      const r = await room("wt-10")
      const wake = await arm(r, `Call the chariox.events.timer tool once with declare true, label "WT10 review" and delay_ms 600000, with this turn's task_id and origin_prompt_id. ${NO_WAIT} End your turn at once with the single word ARMED.`, isDeclared)
      const waiting = wake && await waitingSeen(r, "declared")
      const before = waiting && await statusOf(r)
      if (waiting) await prompt(r, "Reply OK.")
      const answered = !!waiting && await turnsSettle(r, 2)
      const after = answered ? await becomes(r, idleBoth, 10000) : null
      const settled = answered && await until(async () => { const w = await wakeById(r, wake.id); return w?.state === "cancelled" ? w : null }, "the declared wait is cancelled", 20000).catch(() => null)
      await keep("WT-10", r)
      cell("WT-10", !!(answered && after?.ms !== null && settled?.fire_count === 0), { wake: brief(wake), before, answered, after, settled: brief(settled) })
    },
    "SC-5": async () => {
      const r = await room("sc-5")
      await prompt(r, "Reply OK.")
      const answered = await turnsSettle(r, 1)
      const before = answered ? await becomes(r, idleBoth, 10000) : null
      const stopped = answered ? await stopAgent(r) : null
      const after = answered ? await statusOf(r) : null
      await keep("SC-5", r)
      cell("SC-5", !!(answered && before.ms !== null && !before.stop_ends.length && !stopped.error && stopped.ms < 3000 && after.word === "idle"), { before, stop: stopped, after })
    },
    "WT-9": async () => {
      const r = await room("wt-9")
      const wake = await arm(r, `${IDS} ${declare("WT9 check-in", 60000)} When a wake for it arrives later, reply with the single word CHECKED and end your turn.`, isDeclared)
      const waiting = wake && await waitingSeen(r, "declared")
      const fired = waiting && await until(async () => { const w = await wakeById(r, wake.id); return w?.fire_count >= 1 ? w : null }, "the declared wait fires", 180000).catch(() => null)
      const checked = !!fired && await turnsSettle(r, 2)
      const after = checked ? await becomes(r, s => idleBoth(s) || (s.word === "waiting" && s.live_wakes.length > 0), 10000) : null
      // Declaring again after the check-in is the agent's choice: then it waits on the new wait, never on the fired one.
      const again = after?.word === "waiting" && (await wakesOf(r)).some(w => live(w) && isDeclared(w) && w.id !== wake.id)
      const final = wake && await wakeById(r, wake.id)
      await keep("WT-9", r)
      cell("WT-9", !!(checked && after.ms !== null && (again || idleBoth(after)) && final?.fire_count === 1 && !live(final)), { wake: brief(wake), waiting, fired: brief(fired), after, declared_again: again, final: brief(final) })
    },
    "WT-11": async () => {
      const r = await room("wt-11")
      await prompt(r, `${IDS} Start one helper agent with the chariox.agents.run tool: one worker named "helper" whose brief is "Reply with the single word DONE and nothing else." Then end your turn without waiting for it. ${NO_WAIT} When the helper's answer reaches you, reply with the single word GOT-DONE and end your turn.`)
      // The parent read every 500 ms from the prompt until the child has answered, its result reached the parent and the parent is idle.
      const samples = [], t0 = Date.now()
      let kid = null, kidDone = false, final = null
      while (!final && Date.now() - t0 < 360000) {
        const s = await statusOf(r)
        kid ??= await k.rpc(listDescendantsRequest(r.R, r.agent)).then(x => x.AgentTree.tree.nodes.find(n => n.agent_id !== r.agent)?.agent_id ?? null, () => null)
        if (kid && !kidDone) kidDone = done(await turnsOf({ R: r.R, agent: kid })).length >= 1
        samples.push({ t: Date.now() - t0, kid_running: !!kid && !kidDone, ...s })
        const turns = await turnsOf(r)
        if (kidDone && idleBoth(s) && turns.length && turns.every(turn => turn.lifecycle === "completed") && turns.some(turn => whole(turn).includes("GOT-DONE"))) final = s
        else await delay(500)
      }
      save("WT-11-reads.json", samples)
      if (kid) save("WT-11-kid-turns.json", await turnsOf({ R: r.R, agent: kid }))
      await keep("WT-11", r)
      const during = samples.filter(s => s.kid_running)
      const waited = during.filter(s => s.word === "waiting")
      const mode = waited.length ? "waited" : during.length ? "inline" : "unseen"
      const empty = samples.filter(s => s.word === "waiting" && !s.stop_ends.length)
      const named = waited.every(s => s.stop_ends.some(e => e.kind === "sub_agent"))
      const pass = !!(kid && kidDone && final && !empty.length && named)
      cell("WT-11", pass && mode === "unseen" ? null : pass, { kid, kid_done: kidDone, mode, while_running: during.slice(0, 3), waiting_unnamed: waited.filter(s => !s.stop_ends.some(e => e.kind === "sub_agent")).slice(0, 3), waiting_empty: empty.slice(0, 3), final })
    },
    "SC-1b": async () => {
      const r = await room("sc-1b")
      const proc = await arm(r, `${IDS} Do these four steps in order. 1) Call the chariox.terminal_open tool to open a terminal. 2) Call the chariox.terminal_send tool with its terminal_id, text "sleep 300" and enter true. 3) Call the chariox.events.terminal tool with that terminal_id, until ["finished"], the after_offset terminal_send returned, and label "SC1b terminal". 4) Call the chariox.events.process tool with argv ["sleep","300"] and label "SC1b command". ${NO_WAIT} Then end your turn at once with the single word ARMED. If you are later woken, reply with the single word WOKEN.`, w => isProcess(w) && w.label === "SC1b command")
      const term = proc && await until(async () => (await wakesOf(r)).find(w => live(w) && w.kind === "terminal"), "the terminal wait is armed", 30000).catch(() => null)
      const waiting = term && await waitingSeen(r, "background_command")
      const armed = waiting ? await becomes(r, s => s.stop_ends.some(e => e.kind === "terminal") && s.stop_ends.some(e => e.kind === "command"), 10000) : null
      if (!armed || armed.ms === null) { await keep("SC-1b", r); return cell("SC-1b", false, { why: "stop_ends never named a terminal and a command", process: brief(proc), terminal: brief(term), read: armed }) }
      const stopped = await stopAgent(r)
      const pid = pidOf(proc)
      const after = await becomes(r, s => idleBoth(s) && !s.stop_ends.length && !s.live_wakes.length && (!pid || gone(pid)), 5000)
      const terminalAfter = await wakeById(r, term.id)
      await keep("SC-1b", r)
      cell("SC-1b", !stopped.error && after.ms !== null && !!terminalAfter && !live(terminalAfter), { stop_ends: armed.stop_ends, stop: stopped, pid, pid_gone: !pid || gone(pid), terminal_after: brief(terminalAfter), after })
    },
    // Three waits, then a cold restart of the kernel (killed, started again on its state; the Vault is unlocked and every
    // Room attached again, as a client does). Each Room is read every 500 ms for 30 s.
    "WT-7": async () => {
      const noted = " If you are later woken or told about it, do not start anything again: reply with the single word NOTED and end your turn."
      const trio = await Promise.all(["wt-7p", "wt-7n", "wt-7d"].map(room))
      const armed = await Promise.all([
        arm(trio[0], `${IDS} ${kernelStarted("WT7p", "sleep 600")}${noted}`, w => isProcess(w) && w.label === "WT7p"),
        arm(trio[1], `${IDS} ${leaveRunning("sleep 600")}${noted}`, adopted("left_running", "below_provider")),
        arm(trio[2], `${IDS} ${declare("WT7d", 600000)}${noted}`, isDeclared),
      ])
      const pids = armed.map(pidOf)
      // Only the exact processes the drill saw (start time), and a zombie counts as gone.
      const same = pid => { const stat = pid > 1 && procStat(pid); return !!stat && stat[0] !== "Z" && stat[19] === seen.get(pid) }
      const cleanup = () => { for (const pid of pids) if (same(pid)) try { process.kill(pid, "SIGKILL") } catch {} }
      if (armed.some(w => !w)) {
        for (const [i, r] of trio.entries()) await keep(`WT-7${"pnd"[i]}`, r)
        cleanup()
        return cell("WT-7", false, { why: "a wait was never armed", armed: armed.map(brief) })
      }
      const before = await Promise.all(trio.map(statusOf))
      const kernelPid = await k.coldRestart("SIGKILL")
      await k.rpc({ UnlockCredentialVault: { passphrase, duration: { kind: "until_kernel_stops" }, surface: "terminal" } })
      for (const r of trio) await reattach(r)
      k.note("wt7-restarted", { pid: kernelPid })
      // The armed wake, or the live wake that holds the same process after the restart.
      const wakeFor = (wakes, orig, pid) => wakes.find(w => w.id === orig.id && live(w)) ?? wakes.find(w => live(w) && pid && pidOf(w) === pid) ?? wakes.find(w => w.id === orig.id) ?? null
      const outcomeOf = (i, s, w, pid) => {
        if (i === 2) return w && live(w) && s.word === "waiting" ? "waiting" : null
        if (w?.state === "lost" && s.word !== "waiting" && s.tree !== "waiting") return "lost"
        if (w && live(w) && same(pid) && s.word === "waiting") return i === 0 ? "re-adopted" : "waiting"
        return null
      }
      const watch = async (r, i) => {
        const orig = armed[i], pid = pids[i], reads = [], t0 = Date.now()
        let settled = null
        while (Date.now() - t0 < 30000) {
          const s = await statusOf(r).catch(error => ({ error: String(error.message ?? error).slice(0, 200) }))
          const w = s.error ? null : wakeFor(await wakesOf(r), orig, pid)
          reads.push({ t: Date.now() - t0, ...s, wake: brief(w), process_alive: pid ? same(pid) : null })
          const outcome = s.error ? null : outcomeOf(i, s, w, pid)
          if (outcome && !settled) settled = { outcome, ms: Date.now() - t0, word: s.word, tree: s.tree, wake: brief(w) }
          await delay(500)
        }
        // Waiting is only true while a wake can end it.
        const offences = reads.filter(s => (s.word === "waiting" || s.tree === "waiting") && !s.live_wakes?.length)
        return { room: r.alias, settled, offences: offences.length, first_offence: offences[0] ?? null, last: reads.at(-1), reads }
      }
      const seenAfter = await Promise.all(trio.map(watch))
      save("WT-7-reads.json", seenAfter.map(({ room, reads }) => ({ room, reads })))
      for (const [i, r] of trio.entries()) await keep(`WT-7${"pnd"[i]}`, r)
      cleanup()
      const report = seenAfter.map(({ reads, ...rest }) => rest)
      cell("WT-7", report.every(x => x.settled && !x.offences), { kernel_pid: kernelPid, armed: armed.map(brief), before, after: report })
    },
  }

  const chosen = Object.keys(cells).filter(id => !only || only.includes(id))
  const unknown = (only ?? []).filter(id => !cells[id] && id !== "WT-12")
  if (unknown.length) throw new Error(`unknown cells: ${unknown.join(", ")}`)
  // WT-12: from start to end, every 2 s, every agent of every drill Room. An agent that shows as waiting (turn ended,
  // waiting_on present) must have a live wake or a waiting task; each sample that has neither is an offence.
  const sweep = { samples: 0, offences: 0, first: [], errors: 0 }
  let sweeping = true
  const sampler = (async () => {
    while (sweeping) {
      for (const { R, alias } of [...rooms]) {
        try {
          const state = (await k.rpc({ GetSessionState: { session_id: R } })).SessionState
          const tasks = state.agent_tasks ?? state.session.agent_tasks ?? []
          for (const [agent, activity] of Object.entries(state.agent_activity ?? {})) {
            sweep.samples++
            const waiting_on = activity.liveness?.waiting_on
            // The kernel's rule: waiting is an idle agent whose liveness names a wait; a working one waits on its provider.
            if (!waiting_on || activity.status !== "idle" || state.session.prompt_states?.[agent]?.active_prompt) continue
            if ((state.session.agent_wakes ?? []).some(w => w.agent_id === agent && live(w)) || tasks.some(t => t.agent_id === agent && t.state === "waiting")) continue
            sweep.offences++
            if (sweep.first.length < 5) sweep.first.push({ at: new Date().toISOString(), room: alias, agent, status: activity.status, waiting_on, stop_ends: activity.liveness?.stop_ends ?? [] })
          }
        } catch { sweep.errors++ }
      }
      await delay(2000)
    }
  })()
  // A cold restart reaches every Room: the cells that restart run after all others have finished.
  const restarts = ["WT-7"]
  const queue = chosen.filter(id => !restarts.includes(id))
  const worker = async () => {
    for (let id = queue.shift(); id; id = queue.shift()) {
      try { await cells[id]() } catch (error) { cell(id, false, { refused: String(error.message ?? error).slice(0, 400) }) }
    }
  }
  await Promise.all(Array.from({ length: Math.min(parallel, queue.length) }, worker))
  queue.push(...chosen.filter(id => restarts.includes(id)))
  await worker()
  sweeping = false
  await sampler
  if (!only || only.includes("WT-12")) cell("WT-12", sweep.samples > 0 && sweep.offences === 0, { rooms: rooms.length, ...sweep })
} catch (error) {
  k.note("error", { message: String(error.message ?? error).slice(0, 400) })
  exitCode = 1
} finally {
  await k.stop()
  // Only the exact processes the drill saw, and only while they are still the same process (start time).
  for (const [pid, start] of seen) {
    const stat = procStat(pid)
    if (stat && stat[0] !== "Z" && stat[19] === start) try { process.kill(pid, "SIGKILL") } catch {}
  }
}
process.exit(exitCode)
