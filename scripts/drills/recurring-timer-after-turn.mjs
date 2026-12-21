// Row 619: an agent that arms "every N" has made a schedule on itself. A real agent (account-free OpenCode by default, or
// Codex on a linked profile) arms a recurring timer (first fire after 5 s, then every 60 s), keeps its turn running through
// that first fire with a 20 s shell sleep, and ends its turn without waiting. Expected (Mac decision 11-26):
//   a  the timer keeps firing after the turn, each fire on time (within the 15 s fire tolerance) and each one waking the agent;
//   b  it stays visible as an armed wake of the agent, and the person's cancel stops it;
//   c  the fire that came while the arming turn still ran wakes the agent once that turn ends, before the next fire
//      (review of #1889: it was retired with the turn);
//   e  it is never scheduled and overdue (11-30 02:51Z: a recurring timer held past due behind its queued fire);
//   b  the person's cancel, between two fires, starts no further turn (review of #1889: the cancellation woke the agent).
// Fire times are read from the wake itself, sampled from the moment it is armed: each fire's lateness is its fired_at minus
// the due time the wake had before that fire, the first one's too. Each fire is matched to its own inbox row (by sequence)
// and through that row's prompt to the turn it started; the drill lets the last fire's delivery settle before judging.
// A scheduled interval the timer skips (its fire still unread, or the fire late by a whole interval) creates no occurrence
// and only counts in the wake's missed_fires: both per-fire cells fail on any interval missed from the end of the arming
// turn to the end of the drill's settle, and on fires that share a prompt.
// Run: node scripts/drills/recurring-timer-after-turn.mjs --kernel-binary <path> --state-root <dir under ~/.chariox/dev>
//      --evidence-dir <dir> [--provider opencode|codex] [--codex-profile-path <CODEX_HOME>] [--model <model>] [--observe-ms 270000]
//      [--opencode-auth <auth.json of a signed-in OpenCode account, e.g. with --model opencode-go/glm-5.3-flash>]
import { execFileSync } from "node:child_process"
import { chmodSync, copyFileSync, mkdirSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"
import { formatProviderChoices, isRegisteredProvider } from "../lib/provider-registry.mjs"

const { flags, need } = drillFlags(process.argv)
const evidence = need("--evidence-dir")
const observeMs = Number(flags.get("--observe-ms") ?? 270000)
const provider = flags.get("--provider") ?? "opencode"
if (!isRegisteredProvider(provider)) throw new Error(`--provider must be one of ${formatProviderChoices()}`)
const model = flags.get("--model") ?? (provider === "codex" ? "gpt-6-luna" : "opencode/big-pickle")
const variant = provider === "codex" ? "low" : null
const LABEL = "R619-EVERY"
const TOLERANCE_MS = 15000
const k = await startDrillKernel({ label: "r619", binary: need("--kernel-binary"), stateRoot: need("--state-root"), evidence, extraEnv: { CHARIOX_ROOM_AGENT_TOOLS: "1", CHARIOX_OPENCODE_BIN: process.env.CHARIOX_DRILL_OPENCODE ?? "/usr/local/bin/opencode" } })
// An OpenCode account the person signed in (`opencode auth login`), placed in the drill kernel's home before the agent starts.
if (flags.get("--opencode-auth")) {
  const data = join(k.dir, "home", ".local", "share", "opencode")
  mkdirSync(data, { recursive: true, mode: 0o700 })
  copyFileSync(need("--opencode-auth"), join(data, "auth.json"))
  chmodSync(join(data, "auth.json"), 0o600)
}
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
  const db = join(k.dir, "chariox", "state", "kernel.db")
  const fireRows = id => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", db, `SELECT sequence, payload FROM agent_inbox WHERE room_id='${R}' AND agent_id='${agent}' ORDER BY sequence`]).toString() || "[]")
    .map(r => ({ sequence: r.sequence, ...JSON.parse(r.payload) }))
    .filter(e => e.kind === "timer_fired" && e.source_id === id)
  // Sample the wake from its arming on: each new fire's lateness is measured against the due time seen just before it.
  const samples = [], fires = []
  let seen = null
  const sample = async () => {
    let w
    try { w = await wakeOf() } catch { return }
    if (!w) return
    const now = Date.now()
    samples.push({ at: new Date(now).toISOString(), state: w.state, fire_count: w.fire_count, next_due_ms: w.next_due_ms, overdue_ms: w.state === "scheduled" && w.next_due_ms ? Math.max(0, now - w.next_due_ms) : 0, last_delivery: w.last_delivery, last_sequence: w.last_sequence, missed_fires: w.missed_fires })
    const before = seen ?? { fire_count: 0, next_due_ms: null }
    if (seen && w.missed_fires > seen.missed_fires) k.note("missed", { missed_fires: w.missed_fires, before: seen.missed_fires, fire_count: w.fire_count, next_due_ms: w.next_due_ms })
    if (w.fire_count > before.fire_count) {
      // Fires the sampling stepped over have no due time of their own: they are recorded and fail the timing cell.
      for (let n = before.fire_count + 1; n < w.fire_count; n++) fires.push({ fire: n, due_ms: null, fired_ms: null, late_ms: null, sequence: null })
      const due = w.fire_count === before.fire_count + 1 ? before.next_due_ms : null
      fires.push({ fire: w.fire_count, due_ms: due, fired_ms: w.last_fired_at_ms, late_ms: due === null ? null : w.last_fired_at_ms - due, sequence: w.last_sequence, state_after: w.state, next_due_ms: w.next_due_ms })
      k.note("fired", fires.at(-1))
    }
    seen = w
    writeFileSync(join(evidence, "samples.json"), JSON.stringify(samples, null, 1) + "\n", { mode: 0o600 })
  }
  await until(async () => { await sample(); return !!seen }, "the recurring timer is armed", 300000)
  k.note("armed", { id: seen.id, interval_ms: seen.interval_ms, first_due_ms: seen.fire_count === 0 ? seen.next_due_ms : null, state: seen.state, fire_count: seen.fire_count })
  await until(async () => { await sample(); return (await turns()).some(t => t.lifecycle === "completed") }, "the arming turn completed", 300000)
  const arming = (await turns())[0]
  k.note("arming-turn", { prompt_id: arming?.prompt_id, started_at_ms: arming?.started_at_ms, completed_at_ms: arming?.completed_at_ms })
  const t0 = Date.now()
  const steadyFrom = await wakeOf()
  while (Date.now() - t0 < observeMs) {
    await delay(2000)
    await sample()
  }
  const last = await wakeOf()
  // Each fire's own inbox row, and the turn its prompt started.
  const settle = async () => {
    const rows = fireRows(seen.id), allTurns = await turns()
    for (const f of fires) {
      const row = rows.find(r => r.sequence === f.sequence) ?? rows.find(r => r.occurrence_id === `${seen.id}-fire-${f.fire}`)
      const turn = row?.prompt_id ? allTurns.find(t => t.prompt_id === row.prompt_id) : null
      Object.assign(f, { sequence: row?.sequence ?? f.sequence, delivery: row?.state ?? null, missed_fires: row?.missed_fires ?? null, prompt_id: row?.prompt_id ?? null, turn: turn ? { prompt_id: turn.prompt_id, started_at_ms: turn.started_at_ms, completed_at_ms: turn.completed_at_ms, lifecycle: turn.lifecycle } : null })
    }
    return allTurns
  }
  // The last fire's delivery settles: every fire's prompt has run to its end (or the wait times out and the cells say so).
  await until(async () => { await settle(); return fires.every(f => f.turn?.lifecycle === "completed") }, "the last fire's delivery settles", 240000).catch(() => {})
  const allTurns = await settle()
  const settled = await wakeOf()
  // Intervals the timer skipped once the arming turn ended: no occurrence, only the wake's count.
  const steadyMissed = (settled?.missed_fires ?? 0) - (steadyFrom?.missed_fires ?? 0)
  k.note("steady-cadence", { missed_fires_from: steadyFrom?.missed_fires ?? null, missed_fires_to: settled?.missed_fires ?? null, steady_missed: steadyMissed })
  writeFileSync(join(evidence, "fires.json"), JSON.stringify(fires, null, 1) + "\n", { mode: 0o600 })
  writeFileSync(join(evidence, "turns.json"), JSON.stringify(allTurns.map(t => ({ prompt_id: t.prompt_id, started_at_ms: t.started_at_ms, completed_at_ms: t.completed_at_ms, lifecycle: t.lifecycle })), null, 1) + "\n", { mode: 0o600 })
  writeFileSync(join(evidence, "fire-rows.json"), JSON.stringify(fireRows(seen.id), null, 1) + "\n", { mode: 0o600 })
  const ended = arming?.completed_at_ms ?? 0
  // A fire wakes the agent when its own row's prompt is a turn of its own, not the arming turn, that ran to its end.
  const woke = f => !!f.turn && f.turn.prompt_id !== arming?.prompt_id && f.turn.lifecycle === "completed"
  // c: the fire that came during the arming turn wakes the agent when that turn ends, before the next fire.
  const queuedFire = fires.find(f => f.fired_ms !== null && f.fired_ms < ended)
  const nextFire = fires.find(f => f.fired_ms !== null && f.fired_ms >= ended)
  const queuedWoke = !!queuedFire && woke(queuedFire) && queuedFire.turn.started_at_ms >= ended && (!nextFire || queuedFire.turn.started_at_ms < nextFire.fired_ms)
  cell("c-the-fire-during-the-turn-wakes-the-agent-after-it", queuedWoke, { fire_during_turn: queuedFire ?? null, arming_turn_ended_ms: ended, next_fire_ms: nextFire?.fired_ms ?? null })
  cell("a-the-recurring-timer-keeps-firing-after-the-turn", fires.length >= 3 && last?.state === "scheduled", { fires: fires.length, state: last?.state })
  cell("a-each-fire-is-on-time", fires.length > 0 && steadyMissed === 0 && fires.every(f => f.late_ms !== null && f.late_ms <= TOLERANCE_MS), { late_ms: fires.map(f => f.late_ms), steady_missed: steadyMissed })
  // Each fire has a turn of its own: as many distinct completed prompts as fires, and no interval skipped.
  const prompts = new Set(fires.filter(woke).map(f => f.turn.prompt_id))
  cell("a-each-fire-wakes-the-agent", fires.length >= 3 && steadyMissed === 0 && fires.every(woke) && prompts.size === fires.length, { steady_missed: steadyMissed, distinct_prompts: prompts.size, fires: fires.map(f => ({ fire: f.fire, sequence: f.sequence, missed_fires: f.missed_fires, delivery: f.delivery, prompt_id: f.prompt_id, turn: f.turn?.lifecycle ?? null })) })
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
