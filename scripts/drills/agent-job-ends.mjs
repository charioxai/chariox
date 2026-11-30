// Row 234: an agent's job reaches a terminal result, wakes its agent once, and no saved job stays
// Starting. Run under a private systemd unit with a clean environment and an approved Codex account:
//   node scripts/drills/agent-job-ends.mjs --state-root ~/.chariox/dev/<task>/drill --evidence-dir <dir> \
//     --kernel-binary <kernel> --relay-binary <relay> --codex-profile-path <codex home>
// A submission refused as its turn ends needs a race a drill cannot place; unit tests cover it
// (jobs::refused_submission_tests).
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { readFileSync } from "node:fs"
import { getSessionHistoryOutlineRequest } from "../../packages/kernel-client/dist/ipc-recall-requests.js"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "codex")
const drill = await createDrill(flags, { kernelEnvironment: { CHARIOX_ROOM_AGENT_TOOLS: "1" } })
const { a, room, record, save } = drill
const outline = async () => JSON.stringify(await a.rpc(getSessionHistoryOutlineRequest(room.id, [room.agent], 80, null, true)))
const idle = async () => {
  const prompt = (await drill.state()).prompt_states?.[room.agent]
  return !prompt?.active_prompt && !prompt?.queued_prompts?.length
}
const jobStates = () => execFileSync("find", [a.dir, "-path", "*/jobs/job-*.json"]).toString().split("\n").filter(Boolean)
  .map(file => JSON.parse(readFileSync(file, "utf8")).state)

try {
  await drill.submit(`Call chariox.jobs.run once with {"command":["/bin/sh","-c","sleep 20; echo job-234-done"],"wait_s":0}. Then end your turn with the reply JOB-STARTED. When Chariox wakes you because that job finished, call chariox.jobs.status for it once and reply with JOB-FINISHED followed by its exit code, nothing else.`)
  await until(async () => (await outline()).includes("JOB-STARTED") && await idle(), "the starting turn ends", 240000)
  record("started-turn-ended", { states: jobStates() })
  await until(async () => /JOB-FINISHED\s*0/.test(await outline()) && await idle(), "the job's completion wakes the agent", 300000)
  const states = jobStates()
  record("finished-turn-ended", { states })
  save("results.json", { states })
  assert(states.length >= 1 && states.every(state => state === "finished"), `job records: ${states}`)
  record("job-cells-pass")
} finally {
  await drill.cleanup()
}
