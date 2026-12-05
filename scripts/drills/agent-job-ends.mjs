// Row 234: an agent's job reaches a terminal result, wakes its agent once, and no saved job stays
// Starting. Run under a private systemd unit with a clean environment and an approved Codex account:
//   node scripts/drills/agent-job-ends.mjs --state-root ~/.chariox/dev/<task>/drill --evidence-dir <dir> \
//     --kernel-binary <kernel> --relay-binary <relay> --codex-profile-path <codex home>
// A submission refused as its turn ends needs a race a drill cannot place; unit tests cover it
// (jobs::refused_submission_tests).
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "codex")
const drill = await createDrill(flags, { kernelEnvironment: { CHARIOX_ROOM_AGENT_TOOLS: "1" } })
const { a, room, work, record, save, query } = drill
const history = join(a.dir, "chariox/history/operational.db")
// Each turn of the room agent, in order, with what the agent said in it.
const turns = () => {
  const rows = JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", history, `SELECT kind, text, document_json FROM public_history WHERE agent_id = '${room.agent}' AND kind IN ('user_prompt', 'provider_output') ORDER BY sequence`]).toString() || "[]")
  const byTurn = new Map()
  for (const row of rows) {
    const turn = JSON.parse(row.document_json).turn_id
    if (!byTurn.has(turn)) byTurn.set(turn, { turn, prompts: [], replies: [] })
    if (row.kind === "user_prompt") byTurn.get(turn).prompts.push(row.text)
    if (row.kind === "provider_output") byTurn.get(turn).replies.push(row.text)
  }
  return [...byTurn.values()]
}
const idle = async () => {
  const prompt = (await drill.state()).prompt_states?.[room.agent]
  return !prompt?.active_prompt && !prompt?.queued_prompts?.length
}
const jobs = () => execFileSync("find", [a.dir, "-path", "*/jobs/job-*.json"]).toString().split("\n").filter(Boolean)
  .map(file => JSON.parse(readFileSync(file, "utf8")))
  .map(({ job_id, wake_id, state, result }) => ({ job_id, wake_id, state, exit_code: result?.exit_code ?? null }))
const completions = () => query(`SELECT payload FROM agent_inbox WHERE agent_id = '${room.agent}' ORDER BY sequence`)
  .map(row => JSON.parse(row.payload)).filter(event => event.kind === "source_completed")
// The job runs until the harness has seen its turn end with it still running, then is released;
// the timeout only bounds cleanup when an assertion fails first. The job runs in the drill
// workspace, so it checks the fixed basename and the state root may hold any character.
const release = join(work, "release-job-234")
const PROMPT = `Call chariox.jobs.run once with {"command":["timeout","600","/bin/sh","-c","until [ -e release-job-234 ]; do sleep 0.2; done; echo job-234-done"],"wait_s":0}. Then end your turn with the reply JOB-STARTED. When Chariox wakes you because that job finished, call chariox.jobs.status for it once and reply with JOB-FINISHED followed by its exit code, nothing else.`

try {
  await drill.submit(PROMPT)
  const submitting = () => turns().find(turn => turn.prompts.some(text => text.trim() === PROMPT))
  await until(async () => submitting()?.replies.includes("JOB-STARTED") && await idle(), "the submitting turn ends", 240000)
  // The job outlives its turn: exactly one, still running, when the turn that started it ended.
  const started = jobs()
  record("submitting-turn-ended", { turn: submitting().turn, jobs: started })
  assert.equal(started.length, 1, `jobs when the submitting turn ended: ${JSON.stringify(started)}`)
  const [job] = started
  assert.equal(job.state, "running", `the job is active when its turn ends: ${JSON.stringify(job)}`)
  assert(!submitting().replies.some(text => text.includes("JOB-FINISHED")), "the submitting turn did not report the finish")
  writeFileSync(release, "")
  record("job-released", { job: job.job_id })

  // Its completion arrives once, as its own later turn, and that turn is the only one after.
  await until(async () => completions().some(event => event.state === "handled") && await idle(), "the job's completion wakes the agent", 300000)
  const delivered = completions()
  const finished = jobs()
  const later = turns().slice(turns().findIndex(turn => turn.turn === submitting().turn) + 1)
  record("completion-turn-ended", { delivered: delivered.map(e => ({ job: e.payload.public_answer?.job_id, prompt: e.prompt_id, state: e.state })), jobs: finished, later })
  save("results.json", { submitting: submitting().turn, job, delivered, finished, later })
  assert.equal(delivered.length, 1, `completions delivered: ${JSON.stringify(delivered)}`)
  const [completion] = delivered
  assert.equal(completion.payload.public_answer?.job_id, job.job_id, "the completion names the submitted job")
  assert.equal(completion.source_id, job.wake_id, "the completion comes from the job's own wake")
  assert.equal(completion.state, "handled")
  assert.equal(later.length, 1, `turns after the submitting turn: ${JSON.stringify(later)}`)
  assert.equal(later[0].turn, completion.prompt_id, "the completion turn is the one that delivered it")
  assert.notEqual(later[0].turn, submitting().turn)
  assert(later[0].replies.some(text => /^JOB-FINISHED\s*0$/.test(text.trim())), `completion turn replies: ${later[0].replies}`)
  assert.deepEqual(finished.map(({ job_id, state, exit_code }) => ({ job_id, state, exit_code })), [{ job_id: job.job_id, state: "finished", exit_code: 0 }])
  record("job-cells-pass", { job: job.job_id, completionTurn: completion.prompt_id })
} finally {
  await drill.cleanup()
}
