// Row 790: a parent whose turn ended while sub-agents it started still run is waiting on them in the
// kernel's session state (GetSessionState), returns to working when a child's end wakes it, and is
// idle once none is left. Real kernel, relay and provider: Claude (haiku) by default, or Codex
// (gpt-6-luna, low) with `--provider codex --codex-profile-path <profile>`; the parent starts its
// children itself with `agent spawn --task` through chariox.room.run_command.
// Run under a private systemd unit with a clean environment and an approved account
// (Claude: CLAUDE_TOKEN_FILE, default /root/.claude-lanes/oauth-token.chariox):
//   node scripts/drills/parent-waits-on-children.mjs --state-root ~/.chariox/dev/<task>/drill \
//     --evidence-dir <dir> --kernel-binary <kernel> --relay-binary <relay> [--cells 1234[56]]
// Cells:
//   1  The parent starts w1 and w2 (each holds a long command) and ends its turn: it is idle and
//      waiting, its waits list sub-agent w1 and sub-agent w2.
//   2  The owner stops w1: once any wake turn of the parent has ended it still waits,
//      on w2 alone.
//   3  w2 ends on its own: the parent wakes (working), then is idle with nothing to wait on.
//   4  The parent starts w3 and w4 and ends its turn; the owner stops both: once its wake turns
//      have ended it is idle with nothing to wait on.
//   5  The parent starts `away` in a second Room and ends its turn: it waits on sub-agent away;
//      the owner then stops away.
//   6  The parent starts `placed` in a second Room and ends its turn; while placed runs, the owner
//      stops the parent: the stop succeeds, placed's task there is cancelled and its turn stops,
//      and the parent rests idle with nothing to wait on.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { cancelActivePromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", flags.get("--provider") ?? "claude")
const cells = [...(flags.get("--cells") ?? "1234")]
assert(cells.every(cell => "123456".includes(cell)), "--cells is a subset of 123456")
const d = await createDrill(flags, { copyClaudeAccount: false })
const { a, room, provider, model, evidence, record, save } = d
const results = {}
const timeline = []
const start = Date.now()

const viewOf = async roomId => (await a.rpc({ GetSessionState: { session_id: roomId } })).SessionState
// The Room's session lists its own agents only; sub-agents are read from the parent's tree.
const descendants = async () => (await a.rpc({ ListDescendants: { session_id: room.id, agent_id: room.agent } })).AgentTree.tree.nodes ?? []
// One look at the parent as GetSessionState projects it.
async function parent(label) {
  const view = await viewOf(room.id)
  const prompts = view.session.prompt_states?.[room.agent]
  const activity = view.agent_activity?.[room.agent] ?? {}
  const on = activity.liveness?.waiting_on
  const sample = {
    t: Math.round((Date.now() - start) / 1000),
    label,
    turn: Boolean(prompts?.active_prompt),
    queued: prompts?.queued_prompts?.length ?? 0,
    status: activity.status ?? null,
    waiting: Boolean(activity.waiting),
    waiting_on: on ? `${on.kind}:${on.detail ?? ""}` : null,
    waits: (activity.liveness?.waiting_events ?? []).map(event => event.label).sort(),
  }
  timeline.push(sample)
  return sample
}
const settled = sample => !sample.turn && sample.queued === 0 && sample.status !== "working"
// The parent has no turn and none queued, and stays so for 15 s: any wake a child's end gave it has
// run and ended.
async function parentAtRest(label, timeout = 300000) {
  let since = null, now
  await until(async () => {
    now = await parent(label)
    if (!settled(now)) { since = null; return false }
    since ??= Date.now()
    return Date.now() - since >= 15000
  }, `the parent rests (${label})`, timeout)
  return now
}
const brief = (name, seconds) => `Run exactly this command with your shell command tool, in the foreground (never in the background), with timeout 900000 ms: timeout ${seconds} tail -f /dev/null . If the tool returns while that command still runs, keep waiting on that same command until it exits. Then reply ${name.toUpperCase()}-DONE as your final answer. Run nothing else.`
async function parentStarts(children, nonce) {
  const commands = children.map(({ name, seconds, room: placed }) => `agent spawn ${name}${placed ? ` --room ${placed}` : ""} --task '${brief(name, seconds)}'`)
  await d.submit(`${nonce}: call the chariox.room.run_command tool once for each of these ${commands.length} commands, exactly as written (they are Room commands for that tool: never run them in a shell, there is no agent program there):\n${commands.map(c => `- ${c}`).join("\n")}\nDo not wait for these sub-agents, do not call chariox.events.yield, and do not check on them. As soon as every command has returned, end your turn with the final answer SPAWNED.`)
  await until(async () => (await parent(`${nonce}-sent`)).turn, `the parent's ${nonce} turn starts`, 120000)
  const ids = {}
  let seen = []
  try {
    await until(async () => {
      const nodes = await descendants()
      seen = nodes.map(node => ({ id: node.agent_id, alias: node.alias ?? null, room: node.room_id ?? null, state: node.state }))
      for (const { name } of children) ids[name] ??= nodes.find(node => node.alias === name)?.agent_id
      return children.every(({ name }) => ids[name])
    }, `the parent started ${children.map(c => c.name)}`, 300000)
  } catch (error) { record(`${nonce}-agents-seen`, { seen }); throw error }
  record(`${nonce}-children`, ids)
  return ids
}
async function attachment(roomId) {
  if (roomId === room.id) return room.attachment
  // A client id of its own: attaching "ao-driver" here would end the driver's attachment to the parent's Room.
  return (await a.rpc({ AttachToSession: { session_id: roomId, client_id: `ao-driver-${roomId}`, capability_level: "FullTerminal" } })).SessionAttached.attachment.id
}
// The owner stops the child's running turn, as `stop` in its sub-agent pane does. The Room's session
// lists no sub-agent tasks, so the stop names the agent.
async function cancelChild(id, roomId = room.id) {
  const answer = await a.rpc(cancelActivePromptRequest(roomId, await attachment(roomId), id))
  record("cancelled", { id, room: roomId, answer: Object.keys(answer)[0] })
}
// A child's own state, as the parent's tree shows it.
const childEnded = async id => ["idle", "ended", "error"].includes((await descendants()).find(node => node.agent_id === id)?.state)

let firstPair
async function cell1() {
  firstPair = await parentStarts([{ name: "w1", seconds: 1200 }, { name: "w2", seconds: 360 }], "C1")
  const rest = await parentAtRest("C1-ended")
  const running = await Promise.all(Object.values(firstPair).map(async id => !(await childEnded(id))))
  results["1"] = { rest, childrenRunning: running }
  assert(running.every(Boolean), "both children still run when the parent's turn has ended")
  assert.equal(rest.status, "idle")
  assert(rest.waiting && rest.waiting_on, `the parent is waiting: ${JSON.stringify(rest)}`)
  assert.deepEqual(rest.waits, ["sub-agent w1", "sub-agent w2"])
}

async function cell2() {
  await cancelChild(firstPair.w1)
  await until(() => childEnded(firstPair.w1), "w1 ends", 120000)
  const rest = await parentAtRest("C2-after-cancel")
  results["2"] = { rest, w2Running: !(await childEnded(firstPair.w2)) }
  assert(results["2"].w2Running, "w2 still runs")
  assert(rest.waiting && rest.waiting_on, `the parent still waits: ${JSON.stringify(rest)}`)
  assert.deepEqual(rest.waits, ["sub-agent w2"])
}

// w2's own successful end reaches the parent once, and a later parent turn handles exactly that
// notice; the turn is read from the inbox row, so a wake shorter than a poll still counts.
const childFinished = id => d.query(`SELECT payload FROM agent_inbox WHERE agent_id = '${room.agent}' ORDER BY sequence`)
  .map(row => JSON.parse(row.payload)).filter(event => event.kind === "child_finished" && event.payload?.child_agent_id === id)
async function cell3() {
  const from = timeline.length
  await until(() => childEnded(firstPair.w2), "w2 ends on its own", 600000)
  await until(async () => childFinished(firstPair.w2).some(event => event.state === "handled"), "w2's end is handled by the parent", 180000)
  const rest = await parentAtRest("C3-after-wake")
  const notices = childFinished(firstPair.w2)
  const woke = timeline.slice(from).find(s => s.label === "C3-after-wake" && s.status === "working") ?? null
  results["3"] = { notices: notices.map(e => ({ state: e.state, prompt: e.prompt_id, outcome: e.payload.outcome, success: e.payload.success, answer: e.payload.public_answer?.excerpt?.slice(-40) })), woke, rest }
  assert.equal(notices.length, 1, `one child_finished for w2: ${JSON.stringify(results["3"].notices)}`)
  const [notice] = notices
  assert.equal(notice.payload.outcome?.kind, "completed", "w2 ended by completing its task")
  assert.equal(notice.payload.success, true, "w2's end is a success")
  assert(notice.payload.public_answer?.excerpt?.includes("W2-DONE"), "the notice carries w2's answer")
  assert.equal(notice.state, "handled")
  assert(notice.prompt_id && notice.prompt_id.startsWith("agent-event-"), `a parent turn of its own handled the notice: ${notice.prompt_id}`)
  assert.equal(rest.status, "idle")
  assert(!rest.waiting && !rest.waiting_on && rest.waits.length === 0, `the parent is idle: ${JSON.stringify(rest)}`)
}

async function cell4() {
  const pair = await parentStarts([{ name: "w3", seconds: 1200 }, { name: "w4", seconds: 1200 }], "C4")
  const before = await parentAtRest("C4-ended")
  for (const id of Object.values(pair)) await cancelChild(id)
  for (const id of Object.values(pair)) await until(() => childEnded(id), `${id} ends`, 120000)
  const rest = await parentAtRest("C4-after-cancel")
  results["4"] = { before, rest }
  assert(before.waiting && before.waits.length === 2, `the parent waited on both: ${JSON.stringify(before)}`)
  assert.equal(rest.status, "idle")
  assert(!rest.waiting && !rest.waiting_on && rest.waits.length === 0, `the parent is idle: ${JSON.stringify(rest)}`)
}

async function cell5() {
  const created = (await a.rpc({ CreateSession: { workspace_id: d.work, worktree_id: d.work, alias: "ao-away", agent_defaults: { provider, account_profile: d.profile, model, effort: "low", permission_level: "yolo" } } })).SessionCreated
  const away = await parentStarts([{ name: "away", seconds: 1200, room: created.session.id }], "C5")
  const rest = await parentAtRest("C5-ended")
  results["5"] = { room: created.session.id, rest }
  await cancelChild(away.away, created.session.id)
  assert(rest.waiting && rest.waiting_on, `the parent waits on its child in another Room: ${JSON.stringify(rest)}`)
  assert(rest.waits.includes("sub-agent away"), `its waits name sub-agent away: ${rest.waits}`)
}

// The child's own tasks in its Room, as the kernel stores them.
const tasksOf = (roomId, id) => d.query(`SELECT payload FROM agent_tasks WHERE room_id = '${roomId}' AND agent_id = '${id}'`)
  .map(row => JSON.parse(row.payload)).map(task => ({ task: task.task_id, state: task.state }))
const turnIn = async (roomId, id) => Boolean((await viewOf(roomId)).session.prompt_states?.[id]?.active_prompt)
async function cell6() {
  const created = (await a.rpc({ CreateSession: { workspace_id: d.work, worktree_id: d.work, alias: "ao-placed", agent_defaults: { provider, account_profile: d.profile, model, effort: "low", permission_level: "yolo" } } })).SessionCreated
  const placedRoom = created.session.id
  const { placed } = await parentStarts([{ name: "placed", seconds: 1200, room: placedRoom }], "C6")
  await until(() => turnIn(placedRoom, placed), "placed's turn runs in its Room", 180000)
  const before = await parentAtRest("C6-ended")
  const running = { turn: await turnIn(placedRoom, placed), tasks: tasksOf(placedRoom, placed) }
  results["6"] = { room: placedRoom, placed, before, running }
  assert(before.waits.includes("sub-agent placed"), `the parent waits on placed: ${JSON.stringify(before)}`)
  assert(running.turn, `placed runs in its Room: ${JSON.stringify(running)}`)
  // The owner's Stop on the parent, as `stop` in its pane sends it: its turn has ended, so the stop
  // ends its parked task and every delegate it holds.
  let stop
  try { stop = Object.keys(await a.rpc(cancelActivePromptRequest(room.id, room.attachment, room.agent)))[0] }
  catch (error) { stop = `error: ${error.message}` }
  record("C6-parent-stop", { answer: stop })
  results["6"].stop = stop
  // Whatever the stop answered, read what it left: placed's task and turn, then the parent at rest.
  let after, stopped = true
  try {
    await until(async () => {
      after = { turn: await turnIn(placedRoom, placed), tasks: tasksOf(placedRoom, placed) }
      return !after.turn && after.tasks.length > 0 && after.tasks.every(t => t.state === "cancelled")
    }, "placed's task is cancelled and its turn stops", 120000)
  } catch { stopped = false }
  const rest = await parentAtRest("C6-after-stop")
  Object.assign(results["6"], { after, rest, parentTasks: tasksOf(room.id, room.agent) })
  assert(!stop.startsWith("error"), `the owner's stop of the parent succeeds: ${stop}`)
  assert(stopped, `placed's task is cancelled and its turn stops: ${JSON.stringify(after)}`)
  assert.equal(rest.status, "idle")
  assert(!rest.waiting && !rest.waiting_on && rest.waits.length === 0, `the parent is idle: ${JSON.stringify(rest)}`)
}

const run = { 1: cell1, 2: cell2, 3: cell3, 4: cell4, 5: cell5, 6: cell6 }
try {
  for (const cell of cells) {
    try { await run[cell](); results[cell] = { ...results[cell], pass: true }; record(`cell-${cell}-PASS`, results[cell]) }
    catch (error) { results[cell] = { ...results[cell], pass: false, error: error.message }; record(`cell-${cell}-FAIL`, results[cell]) }
    await delay(1000)
  }
  save("timeline.json", timeline)
  save("result.json", { provider, model, results })
  const pass = cells.every(cell => results[cell].pass)
  record(pass ? "PASS" : "FAIL", Object.fromEntries(cells.map(cell => [cell, results[cell].pass])))
  process.exitCode = pass ? 0 : 1
} finally {
  await d.cleanup()
}
