// Row 787: every turn a placed agent runs on its worker kernel ends at home, once.
// Run under a private systemd unit with a clean environment, with an approved Codex account or
// OpenCode's no-sign-in model (--provider opencode, no account):
//   node scripts/drills/leased-turn-ends.mjs --state-root ~/.chariox/dev/<task>/drill \
//     --evidence-dir <dir> --kernel-binary <kernel> --relay-binary <relay> \
//     [--provider opencode | --codex-profile-path <codex home>] [--cells D,A,B] [--back-to-back 6]
// Cells:
//   D  prompts sent the moment home shows the previous turn ended (the 20A7/nelpx 11-29 pattern)
//      all end; after the burst, every turn has settled exactly once.
//   A  the relay drops mid-turn; the worker finishes; the end arrives after the relay returns.
//   B  Cloud answers 500, then 429 with a retry hint, while home looks the worker up; the end
//      still arrives.
//   C  the worker kernel restarts mid-turn (after it admitted the turn), so its binding of the turn
//      is rebuilt: the turn ends or its own settlement carries the reason, never left Running.
//   F  the relay dies holding the submit, so the worker never receives the turn: home
//      settles it once, its own settlement carries that reason, and the worker runs nothing of it.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { copyFileSync } from "node:fs"
import { relative } from "node:path"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { isKernelLookup } from "./local-owner-cloud.test-support.mjs"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
if (!flags.has("--provider")) flags.set("--provider", "codex")
const cells = (flags.get("--cells") ?? "D,A,B").split(",")
const backToBack = Number(flags.get("--back-to-back") ?? 6)
let cloudFailures = null
const drill = await createDrill(flags, {
  kernelEnvironment: { CHARIOX_ROOM_AGENT_TOOLS: "1" },
  // Cell B fails only the lookups of another kernel, never a kernel's own relay login.
  cloudFault: (path, ask) => {
    if (!cloudFailures || !isKernelLookup(path, ask)) return null
    const failure = cloudFailures.shift()
    if (!cloudFailures.length) cloudFailures = null
    return failure
  },
})
const { a, b, room, provider, model, profile, record, save, relay } = drill
const results = {}

const turnState = async agent => (await drill.state()).prompt_states?.[agent] ?? null
const idle = async agent => {
  const state = await turnState(agent)
  return !state?.active_prompt && !state?.queued_prompts?.length
}
const historyOf = kernel => sql => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", `${kernel.dir}/chariox/history/operational.db`, sql]).toString() || "[]")
const homeHistory = historyOf(a)
const workerHistory = historyOf(b)
// What of a marker's turn the worker holds in its own history.
const workerSeen = marker => workerHistory(`SELECT kind FROM public_history WHERE text LIKE '%${marker}%'`)
// The exact prompt a marker was sent in, its replies, and its terminal events at home.
const turnRecord = marker => {
  const [prompt] = homeHistory(`SELECT json_extract(document_json,'$.turn_id') AS turn_id FROM public_history WHERE kind='user_prompt' AND text LIKE '%${marker}%'`)
  if (!prompt) return { promptId: null, replies: 0, finalReplies: 0, markerReplies: 0, allMarkerReplies: 0, settlements: 0 }
  const promptId = prompt.turn_id
  const ofTurn = `json_extract(document_json,'$.turn_id')='${promptId}'`
  // Every reply of the exact turn counts. A note the agent writes before a tool call is a reply too, so the
  // answer is what it says after its last tool call: exactly one reply there, carrying the marker, and the
  // marker in no other reply of the turn.
  const [{ replies }] = homeHistory(`SELECT COUNT(*) AS replies FROM public_history WHERE kind='provider_output' AND ${ofTurn}`)
  const [{ lastTool }] = homeHistory(`SELECT COALESCE(MAX(rowid), 0) AS lastTool FROM public_history WHERE kind='provider_tool' AND ${ofTurn}`)
  const [{ finalReplies }] = homeHistory(`SELECT COUNT(*) AS finalReplies FROM public_history WHERE kind='provider_output' AND ${ofTurn} AND rowid > ${lastTool}`)
  const [{ markerReplies }] = homeHistory(`SELECT COUNT(*) AS markerReplies FROM public_history WHERE kind='provider_output' AND ${ofTurn} AND rowid > ${lastTool} AND text LIKE '%${marker}%'`)
  // The marker across every reply of the turn: a duplicated answer before and after a tool call shows here.
  const [{ allMarkerReplies }] = homeHistory(`SELECT COUNT(*) AS allMarkerReplies FROM public_history WHERE kind='provider_output' AND ${ofTurn} AND text LIKE '%${marker}%'`)
  const [{ settlements }] = homeHistory(`SELECT COUNT(*) AS settlements FROM history_events WHERE prompt_id='${promptId}' AND json_extract(event_json,'$.metadata.prompt_settled_at_ms') IS NOT NULL`)
  return { promptId, replies, finalReplies, markerReplies, allMarkerReplies, settlements }
}
// The reason on the exact prompt's settlement event, not on any other turn of the agent.
const settlementReason = promptId => homeHistory(`SELECT json_extract(event_json,'$.metadata.turn_outcome.reason') AS reason FROM history_events WHERE prompt_id='${promptId}' AND json_extract(event_json,'$.metadata.prompt_settled_at_ms') IS NOT NULL`)
  .map(row => row.reason ?? "").join("\n")
const send = text => a.rpc(submitPromptRequest(room.id, room.attachment, placed.id, text, []))

const placed = (await a.rpc({ SpawnAgent: {
  session_id: room.id, alias: "placed", provider, model, effort: "low",
  permission_level: "yolo", account_profile: profile, kernel_ref: b.status.daemon_id,
  worktree_id: `${b.dir}/work`,
} })).AgentSpawned.agent
record("placed-agent", { id: placed.id, worker: b.status.daemon_id })

const pause = ms => new Promise(r => setTimeout(r, ms))
async function settles(label, marker) {
  try {
    await until(() => turnRecord(marker).settlements >= 1, `${label} settles at home`, 30000)
  } catch (error) {
    const { promptId } = turnRecord(marker)
    save(`${label}-history-events.json`, homeHistory(`SELECT kind, prompt_id, turn_id, json_extract(event_json,'$.metadata') AS metadata FROM history_events WHERE prompt_id='${promptId}' OR turn_id='${promptId}'`))
    throw error
  }
}
// Waits for the turn to end at home and settle, then counts again a little later so a second end shows.
async function endsOnce(label, marker, timeout) {
  const started = Date.now()
  await until(() => idle(placed.id), `${label} ends at home`, timeout)
  const ms = Date.now() - started
  await settles(label, marker)
  await pause(10000)
  const turn = turnRecord(marker)
  record(`${label}-ended`, { ms, ...turn })
  return { ms, ...turn }
}
// A turn that must say nothing has no reply at all; one that answers has exactly one answer, the marker.
const settledOnceWith = (turn, replies) =>
  turn.settlements === 1 &&
  (replies === 0
    ? turn.replies === 0
    : turn.finalReplies === 1 && turn.markerReplies === 1 && turn.allMarkerReplies === 1)

try {
  if (cells.includes("D")) {
    // Each successor goes in the moment home is idle, the race that left turns Running.
    const turns = []
    for (let n = 1; n <= backToBack; n++) {
      const marker = `turn-end-d-${n}-${Date.now()}`
      const started = Date.now()
      await send(`Reply with exactly ${marker} as your final answer. Do not use tools.`)
      await until(() => idle(placed.id), `D${n} ends at home`, 240000)
      turns.push({ n, marker, ms: Date.now() - started })
      record(`D${n}-idle`, turns.at(-1))
    }
    // After the burst every turn settled once, with one reply: no turn ended twice.
    for (const turn of turns) await settles(`D${turn.n}`, turn.marker)
    await pause(10000)
    for (const turn of turns) Object.assign(turn, turnRecord(turn.marker))
    results.D = { pass: turns.length === backToBack && turns.every(t => settledOnceWith(t, 1)), turns }
    save("cell-D.json", results.D)
  }
  if (cells.includes("A")) {
    const marker = `turn-end-a-${Date.now()}`
    await send(`Run the shell command \`sleep 40\`, then reply with exactly ${marker} as your final answer.`)
    await until(async () => (await turnState(placed.id))?.active_prompt, "cell A turn is running", 60000)
    await pause(10000)
    await relay.stop()
    // The worker's command and its turn finish while the kernels cannot reach each other.
    await pause(60000)
    const runningWhileCut = !(await idle(placed.id))
    relay.restart()
    record("relay-restarted")
    results.A = { runningWhileCut, ...(await endsOnce("A", marker, 300000)) }
    results.A.pass = results.A.runningWhileCut && settledOnceWith(results.A, 1)
    save("cell-A.json", results.A)
  }
  if (cells.includes("B")) {
    const marker = `turn-end-b-${Date.now()}`
    await send(`Run the shell command \`sleep 20\`, then reply with exactly ${marker} as your final answer.`)
    await until(async () => (await turnState(placed.id))?.active_prompt, "cell B turn is running", 60000)
    // The worker has the turn before the cut, so this exercises the drain, not the submit.
    await pause(8000)
    // A relay restart makes home look the worker up again through Cloud, which fails first.
    await relay.stop()
    cloudFailures = [
      { code: 500, body: { error: { code: "internal_error", message: "drill outage" } } },
      { code: 500, body: { error: { code: "internal_error", message: "drill outage" } } },
      { code: 429, body: { error: { code: "rate_limited", message: "Rate limit exceeded, retry in 3 seconds" } } },
    ]
    relay.restart()
    results.B = { ...(await endsOnce("B", marker, 300000)), cloudFailuresLeft: cloudFailures?.length ?? 0 }
    // Faults the lookup did not use belong to this cell only.
    cloudFailures = null
    results.B.pass = results.B.cloudFailuresLeft === 0 && settledOnceWith(results.B, 1)
    save("cell-B.json", results.B)
  }
  if (cells.includes("C")) {
    const marker = `turn-end-c-${Date.now()}`
    await send(`Run the shell command \`sleep 30\`, then reply with exactly ${marker} as your final answer.`)
    // The worker admitted the turn and its command runs before the restart.
    await until(() => workerSeen(marker).some(row => row.kind === "user_prompt"), "cell C turn admitted on the worker", 60000)
    await pause(5000)
    const runningAtRestart = !(await idle(placed.id)) && workerSeen(marker).every(row => row.kind === "user_prompt")
    record("C-worker-admitted", { runningAtRestart })
    await b.restart()
    const ended = await endsOnce("C", marker, 600000)
    const reason = settlementReason(ended.promptId)
    results.C = { ...ended, runningAtRestart, reason }
    // The answer arrived once, or the turn's own settlement carries the worker-lost reason. A lost turn may
    // have partly run, so a note before its tool call can be there; no reply of it carries the answer.
    const lostWithoutAnswer = ended.settlements === 1 && ended.finalReplies === 0 && ended.allMarkerReplies === 0
    results.C.pass = runningAtRestart &&
      (settledOnceWith(ended, 1) || (lostWithoutAnswer && reason.includes("lost this turn after accepting it")))
    save("cell-C.json", results.C)
  }
  if (cells.includes("F")) {
    const marker = `turn-end-f-${Date.now()}`
    // The submit goes into the frozen relay's socket and dies with it, never reaching the worker.
    relay.freeze()
    await send(`Reply with exactly ${marker} as your final answer. Do not use tools.`)
    await pause(3000)
    // At the kill, home holds the turn and the worker has nothing of it.
    const homeHolds = JSON.stringify((await turnState(placed.id))?.active_prompt ?? null).includes(marker)
    const workerHadIt = workerSeen(marker).length > 0
    record("F-before-kill", { homeHolds, workerHadIt })
    await relay.kill()
    relay.restart()
    record("relay-restarted")
    const ended = await endsOnce("F", marker, 300000)
    const reason = settlementReason(ended.promptId)
    // Settled at home, the turn must not run on the worker afterwards either.
    await pause(30000)
    const workerRuns = workerSeen(marker).length
    results.F = { provider, model, ...ended, homeHolds, workerHadIt, reason, workerRuns }
    // If the worker did get the prompt, the cut came too late and the cell did not exercise the lost submit.
    results.F.exercised = homeHolds && !workerHadIt && workerRuns === 0
    results.F.pass = results.F.exercised && reason.includes("never started on worker kernel") && settledOnceWith(ended, 0)
    save("cell-F.json", results.F)
  }
  save("tasks-home.json", drill.query(`SELECT * FROM agent_tasks WHERE agent_id='${placed.id}'`))
  save("results.json", results)
  for (const cell of cells) assert(results[cell]?.pass === true, `cell ${cell} failed: ${JSON.stringify(results[cell])}`)
  record("all-cells-pass", { cells })
} finally {
  // The kernels' own logs go with their state; keep them as evidence.
  for (const file of execFileSync("find", [drill.root, "-name", "*.ndjson"]).toString().split("\n").filter(Boolean)) {
    copyFileSync(file, `${drill.evidence}/${relative(drill.root, file).replaceAll("/", "_")}`)
  }
  await drill.cleanup()
}
