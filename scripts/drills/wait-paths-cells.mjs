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
// Run: node scripts/drills/wait-paths-cells.mjs --kernel-binary <path> --token-file <file>
//   --state-root /root/.chariox/dev/<lane>/state --evidence-dir <dir> [--provider claude|codex|opencode] [--link-profile <dir>]
//   [--model <id>] [--only W1-process,WC-1] [--parallel 3]
import { randomBytes } from "node:crypto"
import { execFileSync } from "node:child_process"
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { cancelAgentWakeRequest, steerQueuedPromptRequest, submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"

const { flags, need } = drillFlags(process.argv)
const evidence = need("--evidence-dir")
const provider = flags.get("--provider") ?? "claude"
const defaults = { claude: "claude-haiku-5-5", codex: "gpt-6-luna", opencode: "opencode-go/deepseek-v4.1-flash" }
if (!defaults[provider]) { console.error(`--provider must be claude, codex or opencode, not ${provider}`); process.exit(2) }
const model = flags.get("--model") ?? defaults[provider]
const tokenFile = provider === "claude" ? need("--token-file") : null
const linkProfile = provider === "claude" ? null : need("--link-profile")
const only = flags.get("--only")?.split(",").filter(Boolean) ?? null
const parallel = Math.max(1, Number(flags.get("--parallel") ?? 3))
const SHELL = provider === "claude" ? "the Bash tool" : "your shell tool"
const NO_WAIT = "Do NOT call events_yield, and do not wait, poll or sleep."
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
    return { R, agent, attached, work }
  }
  const turnsOf = async r => (await k.rpc({ GetSessionHistoryOutline: { session_id: r.R, agent_ids: [r.agent], latest_prompt_count: 40, include_prefetched_content: true } })).SessionHistoryOutline.agents[0]?.turns ?? []
  const done = turns => turns.filter(turn => turn.lifecycle === "completed")
  const wakesOf = async r => ((await k.session(r.R)).agent_wakes ?? []).filter(w => w.agent_id === r.agent)
  const wakeById = async (r, id) => (await wakesOf(r)).find(w => w.id === id)
  const prompt = (r, ask) => k.rpc(submitPromptRequest(r.R, r.attached, r.agent, ask, []))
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
  const kernelStarted = (label, cmd) => `Call the chariox events_process tool once with argv ["sh","-c","${cmd}"] and label "${label}". ${NO_WAIT} End your turn at once with the single word ARMED.`
  const handOver = (label, cmd) => `Run exactly this one command with ${SHELL}: sh -c '${cmd}' >/dev/null 2>&1 & echo $!   It prints a PID. Then call the chariox events_process tool once with pid set to that PID and label "${label}", and no argv. ${NO_WAIT} End your turn at once with the single word ARMED.`
  const declare = (label, ms) => `Call the chariox events_timer tool once with declare true, label "${label}" and delay_ms ${ms}. ${NO_WAIT} End your turn at once with the single word ARMED.`
  const leaveRunning = cmd => `Run exactly this one command with ${SHELL}, NOT in its background mode: nohup sh -c '${cmd}' >/dev/null 2>&1 &   Then end your turn at once with the single word ARMED. ${NO_WAIT} Do not hand its PID to any tool.`
  const isProcess = w => w.kind === "process"
  const adopted = (...ways) => w => w.kind === "adopted_process" && ways.includes(w.detail?.adoption)
  const isDeclared = w => w.kind === "timer" && w.detail?.declared === true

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
    await k.rpc(cancelAgentWakeRequest(r.R, r.attached, wake.id))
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
      await prompt(r, `Call the chariox events_process tool once with this turn's task_id and origin_prompt_id, pid 1 and label "W2R", and no argv. Then reply with the exact error text the tool returned, word for word, and nothing else. ${NO_WAIT}`)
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
      }, "the agent waits through the kernel", 120000).catch(() => null)
      remember(pidOf(waited))
      const sentAt = Date.now()
      await prompt(r, "Quick question while the build runs: reply with the word HERE followed by six times seven, written together with no space, then keep waiting for the build.")
      // An agent still inside its turn holds the message in the queue: steer it in, as an urgent message is.
      await delay(2000)
      const queued = (await k.session(r.R)).prompt_states?.[r.agent]?.queued_prompts?.[0]
      if (queued) await k.rpc(steerQueuedPromptRequest(r.R, r.attached, r.agent, queued.id)).catch(error => k.note("steer-refused", { error: String(error.message ?? error).slice(0, 200) }))
      const answered = await until(async () => (await turnsOf(r)).findIndex(turn => whole(turn).includes("HERE42")) + 1, "the mid-build answer", 20000).catch(() => 0)
      const answerS = answered ? Math.round((Date.now() - sentAt) / 1000) : null
      const woken = answered > 0 && await until(async () => {
        const turns = await turnsOf(r), wakes = await wakesOf(r)
        return done(turns).length > answered && turns.at(-1).lifecycle === "completed" && wakes.some(w => w.fire_count > 0 || w.state === "exited")
      }, "the agent is woken at the build's end", 600000).then(() => true, () => false)
      await keep("WS-silent", r)
      cell("WS-silent", !!(waited && answered && woken), { waited_on: brief(waited), queued_at_message: !!queued, answer_s: answerS, woken, seconds: Math.round((Date.now() - t0) / 1000) })
    },
  }

  const chosen = Object.keys(cells).filter(id => !only || only.includes(id))
  const unknown = (only ?? []).filter(id => !cells[id])
  if (unknown.length) throw new Error(`unknown cells: ${unknown.join(", ")}`)
  const queue = [...chosen]
  const worker = async () => {
    for (let id = queue.shift(); id; id = queue.shift()) {
      try { await cells[id]() } catch (error) { cell(id, false, { refused: String(error.message ?? error).slice(0, 400) }) }
    }
  }
  await Promise.all(Array.from({ length: Math.min(parallel, chosen.length) }, worker))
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
