import assert from "node:assert/strict"
import test from "node:test"
import { runJobsVerb } from "./jobs-command.js"

const job = { job_id: "job-1", agent_id: "owner", command: "make test", state: "running", placement: "local", started_at_ms: 1, deleted: false }

test("jobs run, list and show send the owner job operations on the kernel target", async () => {
  const calls: Record<string, unknown>[] = []
  const answers: Record<string, unknown>[] = [
    { result: "job_started", job },
    { result: "jobs_listed", jobs: [job] },
    { result: "job_shown", job: { ...job, state: "finished" }, live_output: null, job_result: { exit_code: 0, output_tail: "ok\n" } },
  ]
  const send = async (body: Record<string, unknown>) => {
    calls.push(body)
    return { RunCommand: { result: answers.shift() } }
  }
  assert.deepEqual(await runJobsVerb({ verb: "run", command: ["make", "test"], directory: "/srv/app", timeoutSeconds: 600 }, send), { job })
  assert.deepEqual(await runJobsVerb({ verb: "list" }, send), { jobs: [job] })
  const shown = await runJobsVerb({ verb: "show", jobId: "job-1" }, send)
  assert.deepEqual(shown.job_result, { exit_code: 0, output_tail: "ok\n" })
  assert.deepEqual(calls, [
    { RunCommand: { target: { kind: "kernel" }, operation: { operation: "job_run", command: ["make", "test"], directory: "/srv/app", timeout_s: 600 } } },
    { RunCommand: { target: { kind: "kernel" }, operation: { operation: "job_list" } } },
    { RunCommand: { target: { kind: "kernel" }, operation: { operation: "job_show", job_id: "job-1" } } },
  ])
})

test("an older kernel that does not know owner jobs is named as the reason", async () => {
  const send = async () => { throw new Error("unknown variant `job_list`, expected one of `exec_list`, `exec_open`") }
  await assert.rejects(runJobsVerb({ verb: "list" }, send), (error: Error & { code?: string }) =>
    error.code === "kernel_incompatible" && /Owner jobs requires kernel protocol 1040/.test(error.message))
})
