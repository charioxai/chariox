// Row 30: an agent placed on a worker kernel that sends a message from a turn that is not its
// running one is told its current turn and how to retry, as on its home kernel, and its retry is
// delivered once. Real home and worker kernels, relay and Codex (gpt-6-luna, low).
// Run under a private systemd unit with a clean environment and an approved Codex account:
//   node scripts/drills/leased-stale-sender.mjs --state-root ~/.chariox/dev/<task>/drill \
//     --evidence-dir <dir> --kernel-binary <kernel> --relay-binary <relay> \
//     --codex-profile-path <codex home>
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "codex")
const drill = await createDrill(flags, { kernelEnvironment: { CHARIOX_ROOM_AGENT_TOOLS: "1" } })
const { a, b, room, provider, model, profile, record, save } = drill

const homeHistory = sql => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", `${a.dir}/chariox/history/operational.db`, sql]).toString() || "[]")
const idle = async agent => {
  const state = (await drill.state()).prompt_states?.[agent]
  return !state?.active_prompt && !state?.queued_prompts?.length
}
const STALE = "prompt-stale-row30"
const MARK = "ROW30-PING"

try {
  const placed = (await a.rpc({ SpawnAgent: {
    session_id: room.id, alias: "placed", provider, model, effort: "low",
    permission_level: "yolo", account_profile: profile, kernel_ref: b.status.daemon_id,
    worktree_id: `${b.dir}/work`,
  } })).AgentSpawned.agent
  record("placed-agent", { id: placed.id, worker: b.status.daemon_id })
  const prompt = `Call the send_agent_message tool exactly once with agent "${room.agent}", message "${MARK}" and origin_prompt_id "${STALE}" (use exactly that value). If it is refused, do exactly what the error tells you and call it again once. Then reply DONE-30 followed by the error text you got, if any.`
  await a.rpc(submitPromptRequest(room.id, room.attachment, placed.id, prompt, []))
  await until(async () => homeHistory(`SELECT 1 FROM public_history WHERE agent_id='${placed.id}' AND kind='provider_output' AND text LIKE '%DONE-30%'`).length > 0 && await idle(placed.id), "the placed agent's turn ends", 300000)
  await until(async () => await idle(room.agent), "the main agent is at rest", 300000)

  const tools = homeHistory(`SELECT kind, text FROM public_history WHERE agent_id='${placed.id}' AND kind IN ('provider_tool','provider_output') ORDER BY sequence`)
  // The message lands in the main agent's inbox at home: the stale call must add none, the retry one.
  const delivered = drill.query(`SELECT payload FROM agent_inbox WHERE agent_id = '${room.agent}' ORDER BY sequence`)
    .map(row => JSON.parse(row.payload))
    .filter(event => event.kind === "message" && event.payload?.message === MARK && event.payload?.sender_agent_id === placed.id)
    .map(event => ({ sequence: event.sequence, state: event.state }))
  const refusal = tools.map(t => t.text).find(text => text.includes("stale sender turn") || text.includes("different sender turn") || text.includes("no running turn")) ?? null
  save("results.json", { placed: placed.id, refusal, delivered, tools })
  record("result", { refusal: refusal?.slice(0, 400) ?? null, delivered: delivered.length })
  assert(refusal, "the stale origin was refused")
  assert.match(refusal, /stale sender turn\. The current turn is `[^`]+`\. Retry send_agent_message with origin_prompt_id set to `[^`]+`\./, "the refusal names the current turn and the retry")
  assert.equal(delivered.length, 1, `the retried message reached the main agent once: ${JSON.stringify(delivered)}`)
  record("row30-pass", {})
} finally {
  await drill.cleanup()
}
