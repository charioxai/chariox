// Row 619: an agent that arms "every N" has made a schedule on itself. A real Codex agent arms a recurring timer (interval 60 s)
// and ends its turn without waiting. Expected (Mac decision 11-26):
//   a  the timer keeps firing after the turn, each fire on time (within the 15 s fire tolerance) and each one waking the agent;
//   b  it stays visible as an armed wake of the agent, and the person's cancel stops it;
//   e  it is never scheduled and overdue (11-30 02:51Z: a recurring timer held past due behind its queued fire).
// Fire times are read from the wake itself: each fire's lateness is its fired_at minus the due time it had before that fire.
// Run: node scripts/drills/recurring-timer-after-turn.mjs --kernel-binary <path> --codex-profile-path <CODEX_HOME>
//      --state-root <dir under ~/.chariox/dev> --evidence-dir <dir> [--model gpt-6-luna] [--observe-ms 270000]
import { mkdirSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"

const { flags, need } = drillFlags(process.argv)
const evidence = need("--evidence-dir")
const observeMs = Number(flags.get("--observe-ms") ?? 270000)
const model = flags.get("--model") ?? "gpt-6-luna"
const LABEL = "R619-EVERY"
const TOLERANCE_MS = 15000
const k = await startDrillKernel({ label: "r619", binary: need("--kernel-binary"), stateRoot: need("--state-root"), evidence, extraEnv: { CHARIOX_ROOM_AGENT_TOOLS: "1" } })
const results = []
let exitCode = 0
const cell = (id, pass, detail = {}) => {
  results.push({ id, status: pass ? "PASS" : "FAIL", ...detail })
  if (!pass) exitCode = 1
  writeFileSync(join(evidence, "cells.json"), JSON.stringify(results, null, 1) + "\n", { mode: 0o600 })
  console.log(id, results.at(-1).status, JSON.stringify(detail))
}
try {
  const profile = (await k.rpc({ LinkProviderAccountProfile: { provider: "codex", label: "r619 drill", path: resolve(need("--codex-profile-path")) } })).ProviderAccountProfile.profile.profile_id
  const work = join(k.dir, "work", "r619")
  mkdirSync(work, { recursive: true })
  const made = (await k.rpc({ CreateSession: { workspace_id: work, worktree_id: work, alias: "r619", agent_defaults: { provider: "codex", account_profile: profile, model, effort: "low", permission_level: "yolo" } } })).SessionCreated
  const R = made.session.id, agent = made.agent.id
  const attached = (await k.rpc({ AttachToSession: { session_id: R, client_id: "r619-owner", capability_level: "FullTerminal" } })).SessionAttached.attachment.id
  await k.client.subscribeToKernelEvents(R, attached)
  await k.rpc({ LaunchProviderRun: { session_id: R, agent_id: agent, adapter_key: "codex", provider: "codex", account_profile: profile, model, variant: "low", native_tui: false } })
  k.note("agent-launched", { model })
  const wakeOf = async () => ((await k.session(R)).agent_wakes ?? []).find(w => w.agent_id === agent && w.label === LABEL)
  const turns = async () => (await k.rpc({ GetSessionHistoryOutline: { session_id: R, agent_ids: [agent], latest_prompt_count: 40, include_prefetched_content: true } })).SessionHistoryOutline.agents[0]?.turns ?? []
  await k.rpc(submitPromptRequest(R, attached, agent, `Call the chariox events_timer tool once with delay_ms 60000, interval_ms 60000 and label "${LABEL}". Do NOT call events_yield and do not wait. End your turn at once with the single word ARMED. Each time a wake for ${LABEL} arrives later, acknowledge it as handled and reply with the single word TICK; never cancel the timer.`, []))
  await until(async () => !!(await wakeOf()), "the recurring timer is armed", 300000)
  await until(async () => (await turns()).some(t => t.lifecycle === "completed"), "the arming turn completed", 300000)
  const armed = await wakeOf()
  k.note("armed", { id: armed.id, interval_ms: armed.interval_ms, next_due_ms: armed.next_due_ms, state: armed.state })
  // Sample the wake: each new fire's lateness is measured against the due time seen just before it.
  const samples = [], fires = []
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
      fires.push({ fire: w.fire_count, due: new Date(seen.next_due_ms).toISOString(), fired: new Date(w.last_fired_at_ms).toISOString(), late_ms: w.last_fired_at_ms - seen.next_due_ms, state_after: w.state, next_due: w.next_due_ms ? new Date(w.next_due_ms).toISOString() : null })
      k.note("fired", fires.at(-1))
    }
    seen = w
    writeFileSync(join(evidence, "samples.json"), JSON.stringify(samples, null, 1) + "\n", { mode: 0o600 })
    writeFileSync(join(evidence, "fires.json"), JSON.stringify(fires, null, 1) + "\n", { mode: 0o600 })
  }
  const last = await wakeOf()
  const ticks = (await turns()).filter(t => t.lifecycle === "completed").length - 1
  cell("a-the-recurring-timer-keeps-firing-after-the-turn", fires.length >= 3 && last?.state === "scheduled", { fires: fires.length, state: last?.state })
  cell("a-each-fire-is-on-time", fires.length > 0 && fires.every(f => f.late_ms <= TOLERANCE_MS), { late_ms: fires.map(f => f.late_ms) })
  cell("a-each-fire-wakes-the-agent", ticks >= Math.min(fires.length, 3) && ticks >= 2, { completed_turns_after_arming: ticks, fires: fires.length })
  const worst = Math.max(0, ...samples.map(s => s.overdue_ms))
  cell("e-never-scheduled-and-overdue", worst <= TOLERANCE_MS, { worst_overdue_ms: worst })
  // The person cancels it from the agent's pane; it fires no more.
  if (last?.state === "scheduled") {
    await k.rpc({ CancelAgentWake: { session_id: R, attachment_id: attached, wake_id: last.id } })
    const cancelledAt = await wakeOf()
    await delay(90000)
    const after = await wakeOf()
    cell("b-the-persons-cancel-stops-it", after?.state === "cancelled" && after.fire_count === cancelledAt.fire_count, { state: after?.state, fire_count: after?.fire_count })
  } else {
    cell("b-the-persons-cancel-stops-it", false, { reason: "no armed schedule left to cancel", state: last?.state })
  }
} catch (error) {
  k.note("error", { message: String(error.message ?? error).slice(0, 400) })
  exitCode = 1
} finally {
  await k.stop()
}
process.exit(exitCode)
