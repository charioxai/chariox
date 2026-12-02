// Row 619: an agent that arms "every N" has made a schedule on itself. A real agent (account-free OpenCode by default, or
// Codex on a linked profile) arms a recurring timer (first fire after 5 s, then every 60 s), keeps its turn running through
// that first fire with a 20 s shell sleep, and ends its turn without waiting. Expected (Mac decision 11-26):
//   a  the timer keeps firing after the turn, each fire on time (within the 15 s fire tolerance) and each one waking the agent;
//   b  it stays visible as an armed wake of the agent, and the person's cancel stops it;
//   c  the fire that came while the arming turn still ran wakes the agent once that turn ends, before the next fire
//      (review of #1889: it was retired with the turn);
//   e  it is never scheduled and overdue (11-30 02:51Z: a recurring timer held past due behind its queued fire);
//   b  the person's cancel, between two fires, starts no further turn (review of #1889: the cancellation woke the agent).
// Fire times are read from the wake itself: each fire's lateness is its fired_at minus the due time it had before that fire.
// Run: node scripts/drills/recurring-timer-after-turn.mjs --kernel-binary <path> --state-root <dir under ~/.chariox/dev>
//      --evidence-dir <dir> [--provider opencode|codex] [--codex-profile-path <CODEX_HOME>] [--model <model>] [--observe-ms 270000]
import { mkdirSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"

const { flags, need } = drillFlags(process.argv)
const evidence = need("--evidence-dir")
const observeMs = Number(flags.get("--observe-ms") ?? 270000)
const provider = flags.get("--provider") ?? "opencode"
if (!["opencode", "codex"].includes(provider)) throw new Error("--provider must be opencode or codex")
const model = flags.get("--model") ?? (provider === "codex" ? "gpt-6-luna" : "opencode/big-pickle")
const variant = provider === "codex" ? "low" : null
const LABEL = "R619-EVERY"
const TOLERANCE_MS = 15000
const k = await startDrillKernel({ label: "r619", binary: need("--kernel-binary"), stateRoot: need("--state-root"), evidence, extraEnv: { CHARIOX_ROOM_AGENT_TOOLS: "1", CHARIOX_OPENCODE_BIN: process.env.CHARIOX_DRILL_OPENCODE ?? "/usr/local/bin/opencode" } })
const results = []
let exitCode = 0
const cell = (id, pass, detail = {}) => {
  results.push({ id, status: pass ? "PASS" : "FAIL", provider, model, ...detail })
  if (!pass) exitCode = 1
  writeFileSync(join(evidence, "cells.json"), JSON.stringify(results, null, 1) + "\n", { mode: 0o600 })
  console.log(id, results.at(-1).status, JSON.stringify(detail))
}
try {
  const profile = provider === "codex"
    ? (await k.rpc({ LinkProviderAccountProfile: { provider, label: "r619 drill", path: resolve(need("--codex-profile-path")) } })).ProviderAccountProfile.profile.profile_id
    : (await k.rpc({ GetProviderAccountProfile: { provider, account_profile: "default" } })).ProviderAccountProfile.profile.profile_id
  const work = join(k.dir, "work", "r619")
  mkdirSync(work, { recursive: true })
  const made = (await k.rpc({ CreateSession: { workspace_id: work, worktree_id: work, alias: "r619", agent_defaults: { provider, account_profile: profile, model, effort: "low", permission_level: "yolo" } } })).SessionCreated
  const R = made.session.id, agent = made.agent.id
  const attached = (await k.rpc({ AttachToSession: { session_id: R, client_id: "r619-owner", capability_level: "FullTerminal" } })).SessionAttached.attachment.id
  await k.client.subscribeToKernelEvents(R, attached)
  await k.rpc({ LaunchProviderRun: { session_id: R, agent_id: agent, adapter_key: provider, provider, account_profile: profile, model, variant, native_tui: false } })
  k.note("agent-launched", { provider, model })
  const wakeOf = async () => ((await k.session(R)).agent_wakes ?? []).find(w => w.agent_id === agent && w.label === LABEL)
  const turns = async () => ((await k.rpc({ GetSessionHistoryOutline: { session_id: R, agent_ids: [agent], latest_prompt_count: 40, include_prefetched_content: true } })).SessionHistoryOutline.agents[0]?.turns ?? []).sort((a, b) => a.started_at_ms - b.started_at_ms)
  await k.rpc(submitPromptRequest(R, attached, agent, `Call the chariox events_timer tool once with delay_ms 5000, interval_ms 60000 and label "${LABEL}". Then run the shell command \`sleep 20\` and let it finish. Do NOT call events_yield and do not wait for the timer. Then end your turn with the single word ARMED. Each time a wake for ${LABEL} arrives later, acknowledge it as handled and reply with the single word TICK; never cancel the timer.`, []))
  await until(async () => !!(await wakeOf()), "the recurring timer is armed", 300000)
  await until(async () => (await turns()).some(t => t.lifecycle === "completed"), "the arming turn completed", 300000)
  const armed = await wakeOf()
  const arming = (await turns())[0]
  k.note("armed", { id: armed.id, interval_ms: armed.interval_ms, next_due_ms: armed.next_due_ms, state: armed.state, fire_count: armed.fire_count, arming_turn: { started_at_ms: arming?.started_at_ms, completed_at_ms: arming?.completed_at_ms } })
  // Sample the wake: each new fire's lateness is measured against the due time seen just before it.
  const samples = [], fires = []
  // The arming turn outlasts its first due time: that fire comes while the turn still runs.
  if (armed.fire_count > 0) fires.push({ fire: 1, due: null, fired: new Date(armed.last_fired_at_ms).toISOString(), fired_ms: armed.last_fired_at_ms, late_ms: 0, state_after: armed.state, missed_fires: armed.missed_fires, during_arming_turn: true })
  let seen = armed
  const t0 = Date.now()
  while (Date.now() - t0 < observeMs) {
    await delay(2000)
    let w
    try { w = await wakeOf() } catch { continue }
    if (!w) continue
    const now = Date.now()
    samples.push({ at: new Date(now).toISOString(), state: w.state, fire_count: w.fire_count, next_due_ms: w.next_due_ms, overdue_ms: w.state === "scheduled" && w.next_due_ms ? Math.max(0, now - w.next_due_ms) : 0, last_delivery: w.last_delivery, missed_fires: w.missed_fires })
    if (w.fire_count > seen.fire_count) {
      fires.push({ fire: w.fire_count, due: new Date(seen.next_due_ms).toISOString(), fired: new Date(w.last_fired_at_ms).toISOString(), fired_ms: w.last_fired_at_ms, late_ms: w.last_fired_at_ms - seen.next_due_ms, state_after: w.state, next_due: w.next_due_ms ? new Date(w.next_due_ms).toISOString() : null })
      k.note("fired", fires.at(-1))
    }
    seen = w
    writeFileSync(join(evidence, "samples.json"), JSON.stringify(samples, null, 1) + "\n", { mode: 0o600 })
    writeFileSync(join(evidence, "fires.json"), JSON.stringify(fires, null, 1) + "\n", { mode: 0o600 })
  }
  const last = await wakeOf()
  const allTurns = await turns()
  writeFileSync(join(evidence, "turns.json"), JSON.stringify(allTurns.map(t => ({ prompt_id: t.prompt_id, started_at_ms: t.started_at_ms, completed_at_ms: t.completed_at_ms, lifecycle: t.lifecycle })), null, 1) + "\n", { mode: 0o600 })
  const ticks = allTurns.filter(t => t.lifecycle === "completed").length - 1
  // c: the fire queued during the arming turn wakes the agent when that turn ends, before the next fire.
  const ended = arming?.completed_at_ms ?? 0
  const queuedFire = fires.find(f => f.fired_ms < ended)
  const nextFire = fires.find(f => f.fired_ms >= ended)
  const woken = allTurns.find(t => t.started_at_ms >= ended && (!nextFire || t.started_at_ms < nextFire.fired_ms))
  cell("c-the-fire-during-the-turn-wakes-the-agent-after-it", !!queuedFire && !!woken, { fire_during_turn: queuedFire ?? null, arming_turn_ended_ms: ended, next_fire_ms: nextFire?.fired_ms ?? null, woken_turn_started_ms: woken?.started_at_ms ?? null })
  cell("a-the-recurring-timer-keeps-firing-after-the-turn", fires.length >= 3 && last?.state === "scheduled", { fires: fires.length, state: last?.state })
  cell("a-each-fire-is-on-time", fires.length > 0 && fires.every(f => f.late_ms <= TOLERANCE_MS), { late_ms: fires.map(f => f.late_ms) })
  cell("a-each-fire-wakes-the-agent", ticks >= Math.min(fires.length, 3) && ticks >= 2, { completed_turns_after_arming: ticks, fires: fires.length })
  const worst = Math.max(0, ...samples.map(s => s.overdue_ms))
  cell("e-never-scheduled-and-overdue", worst <= TOLERANCE_MS, { worst_overdue_ms: worst })
  // The person cancels it from the agent's pane; it fires no more.
  if (last?.state === "scheduled") {
    // Cancel between two fires, once the agent is idle: no turn runs and no fire waits.
    await until(async () => { const w = await wakeOf(); return (await turns()).every(t => t.lifecycle !== "open") && w.next_due_ms - Date.now() > 20000 && w.last_delivery !== "pending" }, "the agent is idle between two fires", 180000)
    const turnsBefore = (await turns()).length
    await k.rpc({ CancelAgentWake: { session_id: R, attachment_id: attached, wake_id: last.id } })
    const cancelledAt = await wakeOf()
    k.note("cancelled", { fire_count: cancelledAt.fire_count, state: cancelledAt.state, turns: turnsBefore })
    await delay(90000)
    const after = await wakeOf()
    const turnsAfter = await turns()
    cell("b-the-persons-cancel-stops-it", after?.state === "cancelled" && after.fire_count === cancelledAt.fire_count, { state: after?.state, fire_count: after?.fire_count })
    cell("b-the-persons-cancel-starts-no-turn", turnsAfter.length === turnsBefore, { turns_before: turnsBefore, turns_after: turnsAfter.length, new_turns: turnsAfter.slice(turnsBefore).map(t => ({ prompt_id: t.prompt_id, started_at_ms: t.started_at_ms })) })
  } else {
    cell("b-the-persons-cancel-stops-it", false, { reason: "no armed schedule left to cancel", state: last?.state })
    cell("b-the-persons-cancel-starts-no-turn", false, { reason: "no armed schedule left to cancel", state: last?.state })
  }
} catch (error) {
  k.note("error", { message: String(error.message ?? error).slice(0, 400) })
  exitCode = 1
} finally {
  await k.stop()
}
process.exit(exitCode)
