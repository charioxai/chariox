// Row 566: a parent blocked in `chariox.agents.run` waits on its workers. While the call runs, the
// parent's session state (GetSessionState, the agent pane) lists each worker still running, and the
// shipped wait wording reads "waiting: sub-agent w1 (...)"; an ended worker drops out, and nothing
// is left once the call returned. Real kernel, relay and provider: Codex (gpt-6-luna, low) with
// `--provider codex --codex-profile-path <profile>`, or Claude (haiku) by default.
// Run under a private systemd unit with a clean environment:
//   node scripts/drills/parent-blocked-on-workers.mjs --state-root <dir> --evidence-dir <dir> \
//     --kernel-binary <kernel> --relay-binary <relay> [--provider codex --codex-profile-path <p>] \
//     [--expect waits|none]
// `--expect waits` asserts the row's cell; `--expect none` (a kernel without the fix) only records
// what the pane read.
import assert from "node:assert/strict"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"
import { waitReasonText } from "../../packages/kernel-client/dist/wait-reason.js"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
const expect = flags.get("--expect") ?? "waits"
assert(["waits", "none"].includes(expect), "--expect is waits or none")
const d = await createDrill(flags, { copyClaudeAccount: false })
const { a, room, provider, model, record, save } = d
const timeline = []
const start = Date.now()

const descendants = async () => (await a.rpc({ ListDescendants: { session_id: room.id, agent_id: room.agent } })).AgentTree.tree.nodes ?? []
async function look(label) {
  const view = (await a.rpc({ GetSessionState: { session_id: room.id } })).SessionState
  const activity = view.agent_activity?.[room.agent] ?? {}
  const liveness = activity.liveness
  const on = liveness?.waiting_on
  const nodes = (await descendants()).map(node => `${node.alias ?? node.agent_id}:${node.state}`)
  const sample = {
    t: Math.round((Date.now() - start) / 1000),
    label,
    turn: Boolean(view.session.prompt_states?.[room.agent]?.active_prompt),
    status: activity.status ?? null,
    waiting_on: on ? `${on.kind}:${on.detail ?? ""}` : null,
    waits: (liveness?.waiting_events ?? []).map(event => event.label),
    pane: waitReasonText(liveness, Date.now()) ?? "(no wait line)",
    nodes,
  }
  timeline.push(sample)
  return sample
}
const workerBrief = (name, seconds) => `Run exactly this command with your shell command tool, in the foreground (never in the background), with timeout 900000 ms: timeout ${seconds} tail -f /dev/null . If the tool returns while that command still runs, keep waiting on that same command until it exits. Then reply ${name.toUpperCase()}-DONE as your final answer. Run nothing else.`
const workers = [{ name: "w1", brief: workerBrief("w1", 45) }, { name: "w2", brief: workerBrief("w2", 120) }]

try {
  // Codex holds Chariox tools deferred: the prompt names the tool on the chariox MCP server and how to find it.
  await d.submit(`You must call the MCP tool chariox.agents.run of the chariox MCP server (its function name may read mcp__chariox__chariox_agents_run or chariox_agents_run; if it is not loaded yet, find it with your tool search first). Call it exactly once with origin_prompt_id set to this turn's origin_prompt_id from your hidden context and workers set to this JSON array, exactly as written: ${JSON.stringify(workers)} . The call blocks while the workers run; wait for it to return and run nothing else. Only after it returned, reply RUN-DONE as your final answer. Never reply RUN-DONE without having called chariox.agents.run.`)
  await until(async () => (await look("sent")).turn, "the parent's turn starts", 120000)
  // The call runs until both workers ended: sample the parent every 2 s until its turn is over.
  let sawBoth = null, sawOne = null
  await until(async () => {
    const now = await look("call")
    const nodes = Object.fromEntries(now.nodes.map(node => node.split(":")))
    if (!sawBoth && now.waits.length === 2) sawBoth = now
    if (!sawOne && now.waits.length === 1 && ["idle", "ended"].includes(nodes.w1)) sawOne = now
    await new Promise(resolve => setTimeout(resolve, 1500))
    return !now.turn && now.status !== "working"
  }, "the parent's turn ends after the call returned", 600000)
  const after = await look("after")
  assert(timeline.some(sample => sample.nodes.some(node => /^w[12]:/.test(node))), "the parent started its workers through chariox.agents.run")
  const workingSamples = timeline.filter(sample => sample.label === "call" && sample.status === "working")
  const result = {
    provider, model, expect,
    working_samples: workingSamples.length,
    samples_naming_workers: workingSamples.filter(sample => sample.waits.some(label => label.startsWith("sub-agent "))).length,
    both: sawBoth, one_left: sawOne, after,
  }
  save("result.json", result)
  record("result", result)
  if (expect === "waits") {
    assert(sawBoth, "the pane named both running workers")
    assert.deepEqual(sawBoth.waits, ["sub-agent w1", "sub-agent w2"])
    assert.equal(sawBoth.status, "working")
    assert.match(sawBoth.pane, /^waiting: sub-agent w1 \(.+\), and 1 more$/)
    assert(sawOne, "the pane named w2 alone once w1 ended")
    assert.deepEqual(sawOne.waits, ["sub-agent w2"])
    assert.match(sawOne.pane, /^waiting: sub-agent w2 \(/)
  } else {
    assert.equal(result.samples_naming_workers, 0, "a kernel without the fix names no worker")
  }
  assert.deepEqual(after.waits, [], "nothing is left to wait on once the call returned")
  record("passed")
} finally {
  save("timeline.json", timeline)
  await d.cleanup()
}
