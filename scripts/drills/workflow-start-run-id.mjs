// Row 599: an agent starts a workflow, gets the run id back, and the run's end reaches it once.
// A real Codex agent A is responsible for workflow W (one Codex node N that answers its prompt), so every end of W
// wakes A with "W · Run #<n> (<run id>) completed.". W's default queue is disabled, so A's `workflow run` (through
// chariox.room.run_command) is queued: the start reply must name the run it becomes. The drill enables the queue; the
// run starts with that id and its end wakes A once: A started the run and follows it, and only the notification wakes
// it (the start's receipt of the same end arrives handled). In that wake A reads the notification's inbox payload,
// reports its run_id and starts W once more (SECOND); that run's end must wake A once too, not be dropped as a loop
// (an agent's start begins a new lineage), and A reports that payload's run_id as well.
// PASS: queued start names its run id (kernel and A's reply), the run has that id, each end wakes A exactly once with
// the run id in its line, and the run_id A reads in each end's payload is the id its start returned.
// FAIL on b280e25cecc: the queued start has no run id; the SECOND end is dropped (workflow_notification_loop_dropped).
// FAIL on 693e2086557: each end also wakes A by its start's receipt, and the line has no run id.
// --cell trigger-off: A is not responsible; it follows W's run ends through its own listener, switched off, and starts
// W (the queue is open). A switched-off trigger brings no notification, so the start's receipt of the run's end is A's
// one wake, naming the run. PASS: that wake comes once at the run's end, nothing else wakes A, and A reads the run id.
// FAIL on 5b7123e2d1c: the receipt arrives handled, folded into a notification that never became a prompt: no wake.
// node scripts/drills/workflow-start-run-id.mjs --kernel-binary <kernel> --state-root <~/.chariox/dev/...>
//   --evidence-dir <outside-checkout> [--cell queued|trigger-off] [--turn-s 240]
//   [--provider opencode | --codex-profile-path <product CODEX_HOME>] [--model <model>]
// OpenCode runs its no-sign-in model: no account and no meter.
// History rows are read from the drill kernel's own state files, read-only.
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"

const { flags, need } = drillFlags(process.argv)
const binary = need("--kernel-binary"), stateRoot = need("--state-root"), evidence = need("--evidence-dir")
const provider = flags.get("--provider") ?? "codex", cell = flags.get("--cell") ?? "queued"
const model = flags.get("--model") ?? { codex: "gpt-6-luna", opencode: "opencode/big-pickle" }[provider]
const turnMs = Number(flags.get("--turn-s") ?? 240) * 1000
const W = "drill599"

const sql = (db, query) => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", db, query], { maxBuffer: 64_000_000 }).toString() || "[]")
const checks = []
function check(k, id, passed, detail) {
  checks.push({ id, status: passed ? "PASS" : "FAIL", detail })
  writeFileSync(join(evidence, "verdict.json"), JSON.stringify({ checks }, null, 2) + "\n")
  k.note(id, { passed })
}

const k = await startDrillKernel({ label: "wf599", binary, stateRoot, evidence, extraEnv: { CHARIOX_ROOM_AGENT_TOOLS: "1" } })
const located = new Map()
function database(file, table) {
  if (located.has(file)) return located.get(file)
  const walk = dir => readdirSync(dir, { withFileTypes: true }).flatMap(entry => entry.isDirectory() ? walk(join(dir, entry.name)) : entry.name === file ? [join(dir, entry.name)] : [])
  const path = walk(k.dir).find(path => sql(path, `select name from sqlite_master where name='${table}'`).length)
  if (path) located.set(file, path)
  return path
}
const events = agent => {
  const db = database("operational.db", "history_events")
  return db ? sql(db, "select sequence, event_json from history_events where kind in ('user_prompt','provider_tool','provider_output','provider_status') order by sequence")
    .map(row => ({ sequence: row.sequence, ...JSON.parse(row.event_json) })).filter(e => e.agent_id === agent) : []
}
const prompts = agent => [...new Set(events(agent).filter(e => e.kind === "user_prompt").map(e => e.prompt_id))]
// The wake a run's end gives its responsible agent: one line naming the run by its number and id.
const wakesFor = (agent, run) => [...new Set(events(agent).filter(e => e.kind === "user_prompt" && typeof e.content === "string" && e.content.trim() === `${W} · Run #${run.number} (${run.id}) completed.`).map(e => e.prompt_id))]
// A wake by the start's receipt of the same end: an inbox wake from the run or the queue item it came from.
const receiptWakesFor = (agent, run) => [...new Set(events(agent).filter(e => e.kind === "user_prompt" && String(e.prompt_id).startsWith("agent-event-") && typeof e.content === "string" && [run.id, run.queue_item_id].some(id => id && e.content.includes(`From ${id}`))).map(e => e.prompt_id))]
const answerOf = (agent, prompt) => events(agent).filter(e => e.prompt_id === prompt && e.kind === "provider_output" && typeof e.content === "string").map(e => e.content).join("")

let room, exitCode = 0
try {
  k.note("binary", { sha256: createHash("sha256").update(readFileSync(binary)).digest("hex"), cell, provider, model })
  let profile
  if (provider === "codex") {
    profile = (await k.rpc({ LinkProviderAccountProfile: { provider, label: "wf599", path: need("--codex-profile-path") } })).ProviderAccountProfile.profile.profile_id
    await k.rpc({ RefreshProviderAccountProfile: { provider, account_profile: profile } })
  } else {
    profile = (await k.rpc({ GetProviderAccountProfile: { provider, account_profile: "default" } })).ProviderAccountProfile.profile.profile_id
  }
  const work = join(k.dir, "work", "wf599")
  mkdirSync(work, { recursive: true })
  const made = (await k.rpc({ CreateSession: { workspace_id: work, worktree_id: work, alias: "wf599", agent_defaults: { provider, account_profile: profile, model, effort: "low", permission_level: "yolo" } } })).SessionCreated
  room = made.session.id
  const A = made.agent.id
  const attached = (await k.rpc({ AttachToSession: { session_id: room, client_id: "wf599-owner", capability_level: "FullTerminal" } })).SessionAttached.attachment.id
  await k.client.subscribeToKernelEvents(room, attached)
  const N = (await k.rpc({ SpawnAgent: { session_id: room, provider, account_profile: profile, alias: "echo", model, effort: "low", permission_level: "yolo" } })).AgentSpawned.agent.id
  for (const agent of [A, N]) {
    await k.rpc({ LaunchProviderRun: { session_id: room, agent_id: agent, adapter_key: provider, provider, account_profile: profile, model, variant: "low", native_tui: false } })
  }
  const workflow = (await k.rpc({ CreateWorkflow: { session_id: room, alias: W } })).WorkflowCreated.workflow.id
  const node = (await k.rpc({ AddWorkflowNode: { session_id: room, workflow_ref: workflow, agent_id: N } })).WorkflowNodeAdded.node.id
  await k.rpc({ SetWorkflowNodeCanCompleteRun: { session_id: room, workflow_ref: workflow, node_id: node, can_complete_workflow_run: true } })
  await k.rpc({ CreateWorkflowEndpoint: { session_id: room, workflow_ref: workflow, entry_node_id: node, alias: "entry" } })
  const kernelId = (await k.session(room)).host_daemon_id
  const responsible = await k.rpc({ SetWorkflowResponsible: { session_id: room, workflow_ref: workflow, responsible: { kind: "agent", kernel_id: kernelId, room_id: room, agent_id: A } } })
  k.note("setup", { room, A, N, workflow, node, responsible: Object.keys(responsible)[0] })
  const runs = async () => (await k.rpc({ ListWorkflowRuns: { session_id: room, workflow_ref: workflow, cursor: null, limit: null } })).WorkflowRunsListed.workflow_runs
  const runIdIn = text => text.match(/RUN_ID=([A-Za-z0-9_-]+)/)?.[1] ?? null
  const endedIn = text => text.match(/ENDED=([A-Za-z0-9_-]+)/)?.[1] ?? null
  if (cell === "trigger-off") {
    // A follows W's run ends through its own listener on the source its responsible trigger rode, switched off.
    const source = (await k.session(room)).agent_triggers.find(t => t.agent_id === A && t.responsible_for)?.source?.source?.workflow?.source_id
    await k.rpc({ SetWorkflowResponsible: { session_id: room, workflow_ref: workflow, responsible: { kind: "person" } } })
    const listener = (await k.rpc({ CreateAgentTrigger: { session_id: room, agent_id: A, source: { kind: "notification", source: { workflow: { source_id: source } } } } })).AgentTriggerCreated.trigger.id
    await k.rpc({ UpdateAgentTrigger: { session_id: room, trigger_id: listener, enabled: false } })
    const triggers = (await k.session(room)).agent_triggers.filter(t => t.agent_id === A)
    writeFileSync(join(evidence, "triggers-A.json"), JSON.stringify(triggers, null, 2))
    check(k, "listener-is-off", !!source && triggers.length === 1 && triggers[0].id === listener && triggers[0].enabled === false, { source, listener, triggers: triggers.map(t => ({ id: t.id, enabled: t.enabled })) })

    const request = [
      `Run this exact command with your chariox.room.run_command tool: workflow run ${W} entry ONLY`,
      "Then answer with one line: RUN_ID=<the workflow_run_id in the command's reply>.",
      "When a later message tells you that run ended, run nothing and answer ENDED=<the run id that message names>.",
      "For any other message, run nothing and answer DONE.",
    ].join("\n")
    await k.rpc(submitPromptRequest(room, attached, A, request, []))
    const run = await until(async () => (await runs()).find(r => r.invocation_prompt === "ONLY"), "A's start", turnMs)
    const startTurn = prompts(A)[0]
    await until(async () => (await runs()).find(r => r.id === run.id && ["Completed", "Failed"].includes(r.status)), "the run ends", turnMs * 2)
    await until(() => receiptWakesFor(A, run).length > 0, "the run's end wakes A", turnMs * 2).catch(() => {})
    const wake = receiptWakesFor(A, run)[0]
    if (wake) await until(() => /ENDED=|DONE/.test(answerOf(A, wake)), "A answers its wake", turnMs).catch(() => {})
    // Room for a second wake of the same end, by the receipt or by the notification.
    await new Promise(resolve => setTimeout(resolve, 30000))
    // The wakes at or after the run's end other than its receipt (the start turn's own correction comes before it).
    const ended = (await runs()).find(r => r.id === run.id)?.completed_at_ms ?? 0
    const others = [...new Set(events(A).filter(e => e.kind === "user_prompt" && e.timestamp_ms >= ended && !receiptWakesFor(A, run).includes(e.prompt_id)).map(e => e.prompt_id))]
    check(k, "start-names-its-run", runIdIn(answerOf(A, startTurn)) === run.id, { answered: runIdIn(answerOf(A, startTurn)), run_id: run.id })
    check(k, "end-wakes-A-once-by-its-start", receiptWakesFor(A, run).length === 1 && others.length === 0, { run_id: run.id, completed_at_ms: ended, receipt_wakes: receiptWakesFor(A, run), other_wakes: others })
    check(k, "agent-reads-the-run-id-in-its-wake", !!wake && endedIn(answerOf(A, wake)) === run.id, { ended: wake ? endedIn(answerOf(A, wake)) : null, run_id: run.id })
    // What A's inbox holds of the run's end: the start's receipt with the prompt it woke, if any, and the notification.
    writeFileSync(join(evidence, "inbox-A.json"), JSON.stringify(sql(join(k.dir, "chariox/state/kernel.db"), `select sequence, source_id, occurrence_id, json_extract(payload,'$.kind') kind, json_extract(payload,'$.state') state, json_extract(payload,'$.prompt_id') prompt_id from agent_inbox where agent_id='${A}' order by sequence`), null, 2))
  } else {
    await k.rpc({ UpdateWorkflowPromptQueue: { session_id: room, workflow_ref: workflow, queue_ref: "default", alias: null, priority: null, enabled: false } })

    // 1. A starts W; the queue is disabled, so the start is queued.
    const request = [
      `Run this exact command with your chariox.room.run_command tool: workflow run ${W} entry FIRST`,
      "Then answer with one line: RUN_ID=<the workflow_run_id in the command's reply, or NONE if it has none>.",
      `When a message says "${W} · Run #1 (...) completed.", read that notification with chariox.events.inbox, run exactly:`,
      `workflow run ${W} entry SECOND, and answer two lines: ENDED=<the run_id in the notification's payload> and`,
      "RUN_ID=<the workflow_run_id in that command's reply>.",
      `When a message says "${W} · Run #2 (...) completed.", read that notification with chariox.events.inbox, run nothing`,
      "and answer ENDED=<the run_id in its payload>. For any other message, run nothing and answer DONE.",
    ].join("\n")
    await k.rpc(submitPromptRequest(room, attached, A, request, []))
    const queued = await until(async () => (await k.rpc({ ListQueuedWorkflowPrompts: { session_id: room } })).QueuedWorkflowPromptsListed.queued_prompts[0], "A's queued start", turnMs)
    const startTurn = prompts(A)[0]
    await until(() => /RUN_ID=/.test(answerOf(A, startTurn)), "A answers the run id", turnMs).catch(() => {})
    const answered = runIdIn(answerOf(A, startTurn))
    writeFileSync(join(evidence, "queued-start.json"), JSON.stringify(queued, null, 2))
    const R1 = queued.workflow_run_id ?? null
    check(k, "queued-start-names-its-run", typeof R1 === "string" && R1.length > 0, { queued_prompt_id: queued.id, workflow_run_id: R1 })
    check(k, "agent-reads-the-run-id", R1 !== null && answered === R1, { answered, expected: R1 })

    // 2. The queue opens: the run starts with the reserved id and its end wakes A once.
    await k.rpc({ UpdateWorkflowPromptQueue: { session_id: room, workflow_ref: workflow, queue_ref: "default", alias: null, priority: null, enabled: true } })
    const first = await until(async () => (await runs()).find(run => run.queue_item_id === queued.id), "the queued start's run", 60000)
    check(k, "run-has-the-reserved-id", R1 !== null && first.id === R1, { run_id: first.id, reserved: R1 })
    await until(async () => wakesFor(A, first).length > 0, "FIRST end wakes A", turnMs * 2).catch(() => {})
    if (wakesFor(A, first)[0]) await until(() => /RUN_ID=/.test(answerOf(A, wakesFor(A, first)[0])), "A answers its FIRST wake", turnMs).catch(() => {})
    const second = await until(async () => (await runs()).filter(run => run.invocation_prompt === "SECOND").sort((l, r) => l.number - r.number)[0], "A's SECOND start", turnMs * 2).catch(() => null)
    k.note("second-start", { run: second?.id ?? null, number: second?.number ?? null })
    if (second) {
      await until(async () => (await runs()).find(run => run.id === second.id && ["Completed", "Failed"].includes(run.status)), "SECOND run ends", turnMs * 2).catch(() => {})
      await until(async () => wakesFor(A, second).length > 0, "SECOND end wakes A", turnMs).catch(() => {})
      const doneTurn = wakesFor(A, second)[0]
      if (doneTurn) await until(() => /ENDED=|DONE/.test(answerOf(A, doneTurn)), "A answers its SECOND wake", turnMs).catch(() => {})
    }
    const firstWake = wakesFor(A, first)[0] ?? ""
    const secondAnswer = runIdIn(answerOf(A, firstWake))
    const secondStartTurns = events(A).filter(e => e.kind === "provider_tool" && JSON.stringify(e).includes(`workflow run ${W} entry SECOND`)).map(e => e.prompt_id)
    check(k, "first-end-wakes-A-once", wakesFor(A, first).length === 1 && receiptWakesFor(A, first).length === 0, { run_id: first.id, number: first.number, prompts: wakesFor(A, first), receipt_wakes: receiptWakesFor(A, first) })
    check(k, "agent-reads-the-first-end-run-id", R1 !== null && endedIn(answerOf(A, firstWake)) === R1, { ended: endedIn(answerOf(A, firstWake)), start_reply: answered })
    // The cell's precondition: A starts SECOND from the turn its notification of run #1 woke.
    check(k, "second-started-from-the-notification-turn", secondStartTurns[0] === firstWake, { wake: firstWake, turns: [...new Set(secondStartTurns)] })
    check(k, "agent-reads-the-second-run-id", !!second && secondAnswer === second.id, { answered: secondAnswer, expected: second?.id ?? null })
    check(k, "second-end-wakes-A-once", !!second && wakesFor(A, second).length === 1 && receiptWakesFor(A, second).length === 0, { run_id: second?.id ?? null, number: second?.number ?? null, prompts: second ? wakesFor(A, second) : [], receipt_wakes: second ? receiptWakesFor(A, second) : [] })
    const secondEnded = second ? endedIn(answerOf(A, wakesFor(A, second)[0] ?? "")) : null
    check(k, "agent-reads-the-second-end-run-id", secondAnswer !== null && secondEnded === secondAnswer, { ended: secondEnded, start_reply: secondAnswer })
  }
  const inventory = await k.rpc({ ListWorkflowNotifications: { session_id: room } }).catch(error => ({ error: error.message }))
  writeFileSync(join(evidence, "notifications.json"), JSON.stringify(inventory, null, 2))
  writeFileSync(join(evidence, "workflow-runs.json"), JSON.stringify(await runs(), null, 2))
  writeFileSync(join(evidence, "history-A.json"), JSON.stringify(events(A), null, 2))
  writeFileSync(join(evidence, "history-N.json"), JSON.stringify(events(N), null, 2))
  if (checks.some(c => c.status === "FAIL")) exitCode = 1
} catch (error) {
  k.note("failure", { message: error.message })
  exitCode = 2
} finally {
  if (room) await k.rpc({ EndSession: { session_id: room } }).catch(error => k.note("session-cleanup-failed", { message: error.message }))
  await k.stop()
}
process.exit(exitCode)
