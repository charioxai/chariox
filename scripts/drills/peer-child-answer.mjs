// Row 812: a parent learns what a child on another kernel reported, as it does for a child on its own
// kernel. Both children run the same shell command and report its output and exit; the parent's
// finish notice (child_finished here, peer_event across kernels) must carry that final answer.
// Run under a private systemd unit with a clean environment and an approved Codex account:
//   node scripts/drills/peer-child-answer.mjs --state-root ~/.chariox/dev/<task>/drill \
//     --evidence-dir <dir> --kernel-binary <kernel> --relay-binary <relay> \
//     --codex-profile-path <codex home>
import assert from "node:assert/strict"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "codex")
const d = await createDrill(flags)
const { room, other, provider, model, profileB, record, save, query } = d
const marker = "CHROME158-INSTALLED"
const command = `sh -c 'echo ${marker}; exit 0'`
const task = `Run this shell command once with your shell tool: ${command} . Your final answer is one line: the command's exact output, then "exit code" and its exit status. Do not run anything else.`
const rows = kind => query(`SELECT payload FROM agent_inbox WHERE room_id='${room.id}' AND agent_id='${room.agent}' ORDER BY sequence`).map(r => JSON.parse(r.payload)).filter(r => r.kind === kind)
const idle = async () => !(await d.state()).prompt_states?.[room.agent]?.active_prompt
const reports = answer => {
  const text = JSON.stringify(answer ?? null)
  return text.includes(marker) && /exit code\D{0,6}0/i.test(text)
}
let verdict
try {
  const brief = `You are a Chariox ROOM agent. Use the room command tool (chariox.room.run_command). No owner questions. Run exactly these two commands, once each:
1. agent spawn here --provider ${provider} --model ${model} --effort low --permission yolo --task ${JSON.stringify(task)}
2. agent spawn there --room ${other.id} --kernel ${d.b.status.daemon_id} --provider ${provider} --account-profile ${profileB} --model ${model} --effort low --permission yolo --task ${JSON.stringify(task)}
Both are followed automatically. Then end your turn with STARTED. On each later wake read events_inbox once, acknowledge what you read with handled=true and end the turn.`
  save("brief.json", { brief }); await d.submit(brief)
  await until(async () => rows("child_finished").length >= 1 && rows("peer_event").some(r => r.payload.event === "turn_ended") && await idle(), "both children ended and the parent is idle", 10 * 60000)
  const local = rows("child_finished"), remote = rows("peer_event").filter(r => r.payload.event === "turn_ended")
  save("child-finished.json", local); save("peer-events.json", remote)
  assert.equal(local.length, 1, "one same-kernel finish notice")
  assert.equal(remote.length, 1, "one cross-kernel finish notice")
  assert(reports(local[0].payload.public_answer), "the same-kernel notice carries the output and the exit")
  assert(reports(remote[0].payload.public_answer), "the cross-kernel notice carries the output and the exit")
  verdict = { cell: "C812", provider, model, local: local[0].payload.public_answer, remote: remote[0].payload.public_answer, pass: true }
  save("result.json", verdict); record("PASS", verdict)
} catch (e) {
  save("failure.json", { error: e.message, stack: e.stack })
  save("inbox-failure.json", query(`SELECT payload FROM agent_inbox WHERE room_id='${room.id}' ORDER BY sequence`).map(r => JSON.parse(r.payload)))
  throw e
} finally { await d.cleanup() }
