// Row 787: every turn a placed agent runs on its worker kernel ends at home, once.
// Run under a private systemd unit with a clean environment and an approved Codex account:
//   node scripts/drills/leased-turn-ends.mjs --state-root ~/.chariox/dev/<task>/drill \
//     --evidence-dir <dir> --kernel-binary <kernel> --relay-binary <relay> \
//     --codex-profile-path <codex home> [--cells D,A,B] [--back-to-back 6]
// Cells:
//   D  prompts sent the moment the previous turn ends (the 20A7/nelpx 11-29 pattern) all end.
//   A  the relay drops mid-turn; the worker finishes; the end arrives after the relay returns.
//   B  Cloud answers 500, then 429 with a retry hint, while home looks the worker up; the end
//      still arrives.
//   C  the worker kernel restarts mid-turn, so its binding of the turn is rebuilt: the turn ends or
//      settles with a reason, never left Running.
//   F  the relay dies holding the submit, so the worker never receives the turn: home
//      settles it once with that reason, and the worker runs nothing of it after the relay returns.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { copyFileSync } from "node:fs"
import { relative } from "node:path"
import { getSessionHistoryOutlineRequest } from "../../packages/kernel-client/dist/ipc-recall-requests.js"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { isKernelLookup } from "./local-owner-cloud.test-support.mjs"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "codex")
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
const homeHistory = sql => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", `${a.dir}/chariox/history/operational.db`, sql]).toString() || "[]")
// The exact prompt a marker was sent in, its replies, and its terminal events at home.
const turnRecord = marker => {
  const [prompt] = homeHistory(`SELECT json_extract(document_json,'$.turn_id') AS turn_id FROM public_history WHERE kind='user_prompt' AND text LIKE '%${marker}%'`)
  if (!prompt) return { promptId: null, replies: 0, settlements: 0 }
  const promptId = prompt.turn_id
  const [{ replies }] = homeHistory(`SELECT COUNT(*) AS replies FROM public_history WHERE kind='provider_output' AND json_extract(document_json,'$.turn_id')='${promptId}' AND text LIKE '%${marker}%'`)
  const [{ settlements }] = homeHistory(`SELECT COUNT(*) AS settlements FROM history_events WHERE prompt_id='${promptId}' AND json_extract(event_json,'$.metadata.prompt_settled_at_ms') IS NOT NULL`)
  return { promptId, replies, settlements }
}
const send = text => a.rpc(submitPromptRequest(room.id, room.attachment, placed.id, text, []))

const placed = (await a.rpc({ SpawnAgent: {
  session_id: room.id, alias: "placed", provider, model, effort: "low",
  permission_level: "yolo", account_profile: profile, kernel_ref: b.status.daemon_id,
  worktree_id: `${b.dir}/work`,
} })).AgentSpawned.agent
record("placed-agent", { id: placed.id, worker: b.status.daemon_id })

// Waits for the turn to end at home, then counts again a little later so a second end shows.
async function endsOnce(label, marker, timeout) {
  const started = Date.now()
  await until(() => idle(placed.id), `${label} ends at home`, timeout)
  const ms = Date.now() - started
  try {
    await until(() => turnRecord(marker).settlements >= 1, `${label} settles at home`, 30000)
  } catch (error) {
    const { promptId } = turnRecord(marker)
    save(`${label}-history-events.json`, homeHistory(`SELECT kind, prompt_id, turn_id, json_extract(event_json,'$.metadata') AS metadata FROM history_events WHERE prompt_id='${promptId}' OR turn_id='${promptId}'`))
    throw error
  }
  await new Promise(r => setTimeout(r, 10000))
  const turn = turnRecord(marker)
  record(`${label}-ended`, { ms, ...turn })
  return { ms, ...turn }
}
const settledOnceWith = (turn, replies) => turn.settlements === 1 && turn.replies === replies

try {
  if (cells.includes("D")) {
    const turns = []
    for (let n = 1; n <= backToBack; n++) {
      const marker = `turn-end-d-${n}-${Date.now()}`
      await send(`Reply with exactly ${marker} as your final answer. Do not use tools.`)
      turns.push({ n, marker, ...(await endsOnce(`D${n}`, marker, 240000)) })
    }
    results.D = { pass: turns.length === backToBack && turns.every(t => settledOnceWith(t, 1)), turns }
    save("cell-D.json", results.D)
  }
  if (cells.includes("A")) {
    const marker = `turn-end-a-${Date.now()}`
    await send(`Run the shell command \`sleep 40\`, then reply with exactly ${marker} as your final answer.`)
    await until(async () => (await turnState(placed.id))?.active_prompt, "cell A turn is running", 60000)
    await new Promise(r => setTimeout(r, 10000))
    await relay.stop()
    // The worker's command and its turn finish while the kernels cannot reach each other.
    await new Promise(r => setTimeout(r, 60000))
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
    await new Promise(r => setTimeout(r, 8000))
    // A relay restart makes home look the worker up again through Cloud, which fails first.
    await relay.stop()
    cloudFailures = [
      { code: 500, body: { error: { code: "internal_error", message: "drill outage" } } },
      { code: 500, body: { error: { code: "internal_error", message: "drill outage" } } },
      { code: 429, body: { error: { code: "rate_limited", message: "Rate limit exceeded, retry in 3 seconds" } } },
    ]
    relay.restart()
    results.B = { ...(await endsOnce("B", marker, 300000)), cloudFailuresLeft: cloudFailures?.length ?? 0 }
    results.B.pass = results.B.cloudFailuresLeft === 0 && settledOnceWith(results.B, 1)
    save("cell-B.json", results.B)
  }
  if (cells.includes("C")) {
    const marker = `turn-end-c-${Date.now()}`
    await send(`Run the shell command \`sleep 30\`, then reply with exactly ${marker} as your final answer.`)
    await until(async () => (await turnState(placed.id))?.active_prompt, "cell C turn is running", 60000)
    await new Promise(r => setTimeout(r, 10000))
    await b.restart()
    const ended = await endsOnce("C", marker, 600000)
    const outline = JSON.stringify(await a.rpc(getSessionHistoryOutlineRequest(room.id, [placed.id], 200, null, true)))
    // Either the reply arrived, or the turn ended with a typed reason for the person.
    const outcome = (outline.match(/lost this turn after accepting it[^"]{0,160}/) ?? [])[0] ?? null
    results.C = { ...ended, outcome }
    // The reply arrived once, or the turn ended once with the worker-lost reason.
    results.C.pass = settledOnceWith(ended, 1) || (settledOnceWith(ended, 0) && outcome !== null)
    save("cell-C.json", results.C)
  }
  if (cells.includes("F")) {
    const marker = `turn-end-f-${Date.now()}`
    // The submit goes into the frozen relay's socket and dies with it, never reaching the worker.
    relay.freeze()
    await send(`Reply with exactly ${marker} as your final answer. Do not use tools.`)
    await new Promise(r => setTimeout(r, 3000))
    await relay.kill()
    relay.restart()
    record("relay-restarted")
    const ended = await endsOnce("F", marker, 300000)
    const outline = JSON.stringify(await a.rpc(getSessionHistoryOutlineRequest(room.id, [placed.id], 200, null, true)))
    const reason = outline.includes("never reached worker kernel")
    // Settled at home, the turn must not run on the worker afterwards either.
    await new Promise(r => setTimeout(r, 30000))
    const workerHistory = JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", `${b.dir}/chariox/history/operational.db`,
      `SELECT kind,text FROM public_history WHERE text LIKE '%${marker}%'`]).toString() || "[]")
    results.F = { ...ended, reason, workerRuns: workerHistory.length }
    // If the worker did get the prompt, the cut came too late and the cell did not exercise the lost submit.
    results.F.exercised = workerHistory.length === 0
    results.F.pass = results.F.exercised && reason && settledOnceWith(ended, 0)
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
