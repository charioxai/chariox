import assert from "node:assert/strict"
import test from "node:test"
import { AGENT_VERB_NAMES, runAgentVerb } from "./agent-verbs.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"
import { runGoalCommand, runGoalControl, runGoalStatus } from "./goal-command.js"

function mockKernel(calls: Record<string, unknown>[], opts?: { work?: Record<string, unknown>[] }) {
  const work = opts?.work ?? [
    {
      work_id: "task-vfall-1",
      agent_id: "agent-vfall",
      revision: 14,
      state: "blocked",
      reason: "Provider overloaded (retried 3 times). Use Resume to retry, or Edit/Cancel.",
      goal: {
        id: "goal:task-vfall-1",
        objective: "Ship video latency fixes",
        paused: false,
        check_in_minutes: 10,
      },
    },
  ]
  return async (body: Record<string, unknown>) => {
    calls.push(body)
    if ("ListSessions" in body) return { SessionsListed: { sessions: [{ id: "room-1" }] } }
    if ("ListAgents" in body) return { AgentsListed: { agents: [{ id: "agent-vfall", agent_ref: "a1", alias: "vfall" }] } }
    if ("ListDescendants" in body) return { AgentTree: { tree: { nodes: [] } } }
    if ("GetSessionState" in body) {
      return {
        SessionState: {
          session: {
            id: "room-1",
            agents: [{ id: "agent-vfall", agent_ref: "a1", alias: "vfall" }],
            agent_work: work,
          },
        },
      }
    }
    if ("AttachToSession" in body) return { SessionAttached: { attachment: { id: "att-goal-1" } } }
    if ("SubmitPrompt" in body) return { AgentWorkUpdated: { session_id: "room-1", work: work[0] } }
    if ("DetachFromSession" in body) return { SessionDetached: {} }
    return {}
  }
}

test("Row 1477 chariox goal family is registered in CLI verbs and handles --help", async () => {
  assert.ok(AGENT_VERB_NAMES.includes("goal"), "goal verb family must be registered in AGENT_VERB_NAMES")
  assert.equal(await runAgentVerb(["goal", "--help"]), true)
})

test("Row 1477 goal status prints canonical goal_id, revision, state, and block reason", async () => {
  const calls: Record<string, unknown>[] = []
  const status = await runGoalStatus("vfall", undefined, mockKernel(calls))
  assert.equal(status.session_id, "room-1")
  assert.equal(status.agent_id, "agent-vfall")
  assert.equal(status.goals.length, 1)
  assert.equal(status.goals[0]!.goal_id, "goal:task-vfall-1")
  assert.equal(status.goals[0]!.revision, 14)
  assert.equal(status.goals[0]!.state, "blocked")
  assert.match(status.goals[0]!.reason, /Provider overloaded/)
})

test("Row 1477 goal resume, edit, cancel, pause, and interval send canonical id + revision and detach cleanly", async () => {
  for (const [verb, value, expectedPrompt] of [
    ["resume", undefined, "/goal resume goal:task-vfall-1 14"],
    ["edit", "Ship fixes with tests", "/goal edit goal:task-vfall-1 14 Ship fixes with tests"],
    ["cancel", undefined, "/goal cancel goal:task-vfall-1 14"],
    ["pause", undefined, "/goal pause goal:task-vfall-1 14"],
    ["interval", "15", "/goal interval goal:task-vfall-1 14 15"],
  ] as const) {
    const calls: Record<string, unknown>[] = []
    const result = await runGoalControl(verb, "vfall", value, undefined, mockKernel(calls))
    assert.equal(result.goal_id, "goal:task-vfall-1")
    assert.equal(result.action, verb)
    const submit = calls.find(call => "SubmitPrompt" in call) as { SubmitPrompt: { prompt: string; target_agent_id: string } }
    assert.equal(submit.SubmitPrompt.target_agent_id, "agent-vfall")
    assert.equal(submit.SubmitPrompt.prompt, expectedPrompt)
    assert.ok(calls.some(call => "DetachFromSession" in call), `${verb} detaches ephemeral attachment`)
  }
})

test("Row 1477 goal control omits agent ref when room has one unfinished goal and rejects out-of-range interval", async () => {
  const calls: Record<string, unknown>[] = []
  await runGoalControl("resume", undefined, undefined, undefined, mockKernel(calls))
  const submit = calls.find(call => "SubmitPrompt" in call) as { SubmitPrompt: { prompt: string } }
  assert.equal(submit.SubmitPrompt.prompt, "/goal resume goal:task-vfall-1 14")
  await assert.rejects(runGoalControl("interval", "vfall", "0", undefined, mockKernel([])), /1 and 60/)
})

test("Row 1477 goal edit command entry parses omitted agent for quoted and unquoted objectives and explicit agent", async () => {
  async function runViaEntry(argv: string[]) {
    const calls: Record<string, unknown>[] = []
    const handle = mockKernel(calls)
    const kernel = await startFakeKernel((socket, frame) => {
      void handle(frame.request as Record<string, unknown>).then(response => {
        replyWith(socket, frame, { response })
      })
    })
    const previous = { out: console.log, exit: process.exitCode }
    let out = ""
    let err = ""
    const write = process.stderr.write
    console.log = (line: string) => { out += line }
    process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
    process.exitCode = undefined
    try {
      await runGoalCommand([...argv, "--socket", kernel.path])
      return { out, err, exit: process.exitCode as number | undefined, calls }
    } finally {
      console.log = previous.out
      process.stderr.write = write
      process.exitCode = previous.exit
      await kernel.close()
    }
  }

  for (const [argv, expectedPrompt] of [
    [["goal", "edit", "Ship the fix"], "/goal edit goal:task-vfall-1 14 Ship the fix"],
    [["goal", "edit", "Ship", "the", "fix"], "/goal edit goal:task-vfall-1 14 Ship the fix"],
    [["goal", "edit", "vfall", "Ship", "the", "fix"], "/goal edit goal:task-vfall-1 14 Ship the fix"],
    [["goal", "edit", "--objective", "Ship via flag"], "/goal edit goal:task-vfall-1 14 Ship via flag"],
  ] as [string[], string][]) {
    const res = await runViaEntry(argv)
    assert.equal(res.exit, undefined, `${argv.join(" ")} must succeed (stderr: ${res.err})`)
    const submit = res.calls.find(call => "SubmitPrompt" in call) as { SubmitPrompt?: { prompt: string; target_agent_id: string } } | undefined
    assert.ok(submit?.SubmitPrompt, `${argv.join(" ")} must submit /goal edit`)
    assert.equal(submit.SubmitPrompt.target_agent_id, "agent-vfall")
    assert.equal(submit.SubmitPrompt.prompt, expectedPrompt)
  }
})
