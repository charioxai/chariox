// Row 770: acceptance cells for a remote sub-agent (`agent spawn --kernel`: the parent edge stays on the home kernel,
// the run is leased to the worker kernel). Two private kernels paired through a local relay, a real Codex parent that
// uses only its room commands, and a real Codex child on the worker. Each cell records PASS or FAIL with what was seen.
// Run under a private systemd unit:
//   node scripts/drills/remote-subagent-acceptance.mjs --kernel-binary K --relay-binary R --state-root S
//     --evidence-dir E --provider codex --codex-profile-path P [--cells spawn,cli,steer,cancel,reload,restart,card,delete]
//   or with --provider opencode (account-free opencode/big-pickle; CHARIOX_DRILL_OPENCODE overrides /usr/local/bin/opencode),
//   or with --provider claude (claude-haiku-5-5 signed in on the home; the spawn copies the account to the worker).
import { execFileSync } from "node:child_process"
import { readdirSync, readFileSync } from "node:fs"
import { resolve } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { fileURLToPath } from "node:url"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { listDescendantsRequest } from "../../packages/kernel-client/dist/ipc-agent-requests.js"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

export function extractDirMarker(events, tag) {
  const text = JSON.stringify(events ?? "")
  const match = text.match(new RegExp(`${tag}=(/[^\\s"'\\\\,;)]+)`))
  return match ? match[1].replace(/[.)]+$/, "") : null
}

export function evaluateRestartCell({ interruptedEnd, postEnd, freshMarker, originalWorkerDir, postNode }) {
  if (!interruptedEnd || JSON.stringify(interruptedEnd).includes("RESTARTED")) return false
  if (!postEnd || !freshMarker || !JSON.stringify(postEnd).includes(freshMarker)) return false
  const postDir = extractDirMarker(postEnd, "POSTDIR")
  return Boolean(originalWorkerDir && postDir && postDir === originalWorkerDir) && postNode?.state !== "unreachable"
}

export function evaluateDeleteChildCell({ w1RunningBeforeDelete, w1NodeAfterDelete, w1ProcessesAfterDelete, w2ProcessesAfterDelete }) {
  return (w1RunningBeforeDelete?.length ?? 0) > 0
    && !w1NodeAfterDelete
    && (w1ProcessesAfterDelete?.length ?? 0) === 0
    && (w2ProcessesAfterDelete?.length ?? 0) > 0
}

async function main() {
const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
const wanted = new Set((flags.get("--cells") ?? "spawn,cli,steer,cancel,reload,restart,card,delete").split(","))
const drill = await createDrill(flags, { copyClaudeAccount: false, kernelEnvironment: { CHARIOX_ROOM_AGENT_TOOLS: "1", CHARIOX_OPENCODE_BIN: process.env.CHARIOX_DRILL_OPENCODE ?? "/usr/local/bin/opencode" } })
const { a, b, room, provider, model, record, save, state } = drill
const cells = []
const cell = (name, ok, detail = {}) => { cells.push({ name, result: ok ? "PASS" : "FAIL", ...detail }); save("cells.json", cells); record(`cell ${name}`, { ok, ...detail }) }
const B = b.status.daemon_id
const sqlite = (k, sql) => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", `${k.dir}/chariox/state.db`, sql]).toString() || "[]")
const inbox = () => sqlite(a, `SELECT sequence,payload FROM agent_inbox WHERE agent_id='${room.agent}' ORDER BY sequence`).map(r => ({ sequence: r.sequence, ...JSON.parse(r.payload) }))
const find = (v, key) => { if (!v || typeof v !== "object") return undefined; if (key in v) return v[key]; for (const x of Object.values(v)) { const f = find(x, key); if (f !== undefined) return f } }
const tree = async () => find(await a.rpc(listDescendantsRequest(room.id, room.agent)), "nodes") ?? []
const node = async alias => (await tree()).find(n => n.alias === alias)
const parentIdle = async () => { const p = (await state()).prompt_states?.[room.agent]; return !p?.active_prompt && !(p?.queued_prompts?.length) }
const answers = () => {
  const db = `${a.dir}/chariox/history/operational.db`
  return JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", db, `SELECT sequence,kind,text FROM public_history WHERE agent_id='${room.agent}' ORDER BY sequence`]).toString() || "[]")
}
// Ask the parent to run one room command and wait until its turn and every wake it caused settled.
async function parent(text, label) {
  const before = answers().length
  await a.rpc(submitPromptRequest(room.id, room.attachment, room.agent, text, []))
  await until(async () => (await parentIdle()) && answers().length > before, `parent ${label}`, 300000)
  const said = answers().slice(before).map(r => r.text ?? "").join("\n")
  save(`parent-${label}.txt`, said)
  return said
}
const run = command => `Use the chariox room_run_command tool once to run exactly this room command: ${command}\nThen reply with its exact answer and nothing else. Do not wait for, prompt or follow any agent.`
const finishedFor = (id, after) => inbox().filter(e => e.sequence > after && JSON.stringify(e).includes('"child_finished"') && find(e, "child_agent_id") === id)
const lastSeq = () => inbox().reduce((m, e) => Math.max(m, e.sequence), 0)
// Processes of the worker kernel's tree (provider and its shell commands); the kernel itself is excluded.
function workerProcesses(match) {
  const out = []
  for (const pid of readdirSync("/proc").filter(p => /^\d+$/.test(p))) {
    if (Number(pid) === b.process?.pid) continue
    try {
      const environ = readFileSync(`/proc/${pid}/environ`, "utf8")
      if (!environ.includes(`HOME=${b.dir}/home`)) continue
      const cmd = readFileSync(`/proc/${pid}/cmdline`, "utf8").replaceAll("\0", " ").trim()
      if (!match || cmd.includes(match)) out.push({ pid: Number(pid), cmd })
    } catch {}
  }
  return out
}
async function restartWorker(signal) {
  const old = b.process
  old.kill(signal)
  await until(() => old.exitCode !== null || old.signalCode !== null, "worker exit", 60000)
  return old
}
async function startWorker() {
  b.process = b.start()
  await until(async () => { try { return (await b.rpc({ RelayStatus: null })).RelayStatus.status.connected } catch { return false } }, "worker back", 120000)
  await b.rpc({ UnlockCredentialVault: { passphrase: b.passphrase, duration: { kind: "until_kernel_stops" }, surface: "terminal" } }).catch(e => record("worker unlock", { error: String(e) }))
}
// Give w1 one task through the parent and wait until its turn started on the worker.
async function task(text, label, marker) {
  const seq = lastSeq()
  const said = await parent(run(`prompt w1 "${text}"`), label)
  if (marker) await until(() => workerProcesses(marker).length > 0, `${label} command running on the worker`, 240000)
  return { seq, said }
}
async function finished(id, seq, label, timeout = 600000) {
  try { await until(() => finishedFor(id, seq).length > 0, `${label} child_finished`, timeout) } catch { return undefined }
  return finishedFor(id, seq)
}

try {
  await parent("You are the parent in an acceptance drill. In every later turn do only what that prompt says. When you are woken by an event about a child, read your inbox, acknowledge the events and end your turn with the word NOTED. Never send a message to, prompt or steer any agent unless a prompt from me tells you to. Reply READY.", "setup")
  // (1) spawn on the worker: parent edge on the home, the run on the worker, hidden from the home agent list.
  const seq0 = lastSeq()
  const spawned = await parent(run(`agent spawn w1 --kernel ${B} --provider ${provider} --model ${model}${provider === "opencode" ? "" : " --effort low"} --permission yolo --task "Run the shell command pwd once and reply with W1READY and W1DIR=<exact pwd output> as your final answer."`), "spawn")
  await until(async () => !!(await node("w1")), "w1 in the tree", 120000)
  const w1 = await node("w1"), id = w1.agent_id
  const listed = (await a.rpc({ ListAgents: { session_id: room.id } }).catch(e => ({ error: String(e) })))
  const end0 = await finished(id, seq0, "spawn")
  const originalWorkerDir = extractDirMarker(end0, "W1DIR")
  cell("1-spawn-on-worker", w1.worker_kernel_id === B && w1.parent_agent_id === room.agent && !JSON.stringify(listed).includes(id), { node: w1, spawned: spawned.slice(0, 400), originalWorkerDir })
  cell("2-child-finished-to-parent", !!end0 && JSON.stringify(end0).includes("W1READY") && Boolean(originalWorkerDir), { event: end0?.[0], originalWorkerDir })

  if (wanted.has("steer")) {
    const t = await task("Run this shell command: sleep 70 . When it ends reply SLEPT as your final answer.", "steer-task", "sleep 70")
    const peek = await parent("Use the chariox peek_agent tool once on the agent w1 and reply PEEK-OK if it returned the agent's state, or PEEK-ERR with the error text.", "peek")
    cell("4-peek-running-child", /PEEK-OK/.test(peek), { said: peek.slice(0, 400) })
    await parent(run(`agent steer w1 "Also put the word STEERED in your final answer."`), "steer")
    const end = await finished(id, t.seq, "steer")
    cell("5-steer-reaches-running-leased-turn", !!end && JSON.stringify(end).includes("STEERED"), { event: end?.[0] })
  }
  if (wanted.has("cancel")) {
    const t = await task("Run this shell command: sleep 600 . When it ends reply LONG.", "cancel-task", "sleep 600")
    await parent(run("agent cancel w1"), "cancel")
    const end = await finished(id, t.seq, "cancel", 300000)
    await delay(5000)
    cell("6-cancel-stops-worker-run-and-tells-parent", !!end && workerProcesses("sleep 600").length === 0, { event: end?.[0], left: workerProcesses("sleep 600") })
  }
  if (wanted.has("reload")) {
    let t = await task("Run this shell command: sleep 40 . When it ends reply WRELOAD as your final answer.", "reload-worker", "sleep 40")
    b.process.kill("SIGUSR2")
    let end = await finished(id, t.seq, "reload-worker")
    cell("7a-worker-hot-reload-mid-turn", !!end && JSON.stringify(end).includes("WRELOAD"), { event: end?.[0] })
    t = await task("Run this shell command: sleep 41 . When it ends reply HRELOAD as your final answer.", "reload-home", "sleep 41")
    a.process.kill("SIGUSR2")
    end = await finished(id, t.seq, "reload-home")
    cell("7b-home-hot-reload-mid-turn", !!end && JSON.stringify(end).includes("HRELOAD"), { event: end?.[0] })
  }
  if (wanted.has("restart")) {
    const t = await task("Run this shell command: sleep 120 . When it ends reply RESTARTED as your final answer.", "restart-task", "sleep 120")
    await restartWorker("SIGKILL")
    let seen
    try { await until(async () => (seen = await node("w1"))?.state === "unreachable", "w1 unreachable", 180000) } catch {}
    cell("8a-worker-down-shows-unreachable", seen?.state === "unreachable", { node: seen })
    await startWorker()
    const interruptedEnd = await finished(id, t.seq, "restart-interrupted")
    const freshMarker = `RECONNECTED-${Date.now().toString(36)}`
    const postPrompt = await task(`Run the shell command pwd once and reply with ${freshMarker} and POSTDIR=<exact pwd output> as your final answer.`, "restart-followup")
    const postEnd = await finished(id, postPrompt.seq, "restart-followup")
    const postNode = await node("w1")
    const postDir = extractDirMarker(postEnd, "POSTDIR")
    cell(
      "8b-worker-back-turn-ends-and-parent-told",
      evaluateRestartCell({ interruptedEnd, postEnd, freshMarker, originalWorkerDir, postNode }),
      { interruptedEvent: interruptedEnd?.[0], postEvent: postEnd?.[0], freshMarker, originalWorkerDir, postDir, node: postNode },
    )
  }
  if (wanted.has("card")) {
    const seq = lastSeq()
    await parent(run(`prompt w1 "Call the chariox events.blocked tool with reason: Drill question, answer anything. Then end your turn."`), "card-task")
    let decision
    try { await until(() => (decision = inbox().find(e => e.sequence > seq && /"child_decision"|"child_blocked"/.test(JSON.stringify(e)) && JSON.stringify(e).includes(id))), "card reaches parent", 300000) } catch {}
    cell("9-card-climbs-to-parent", !!decision, { event: decision })
  }
  if (wanted.has("cli")) {
    // Its own child, so a turn that does not end cannot hold w1's later cells.
    const seq = lastSeq()
    await parent(run(`agent spawn wc --kernel ${B} --provider ${provider} --model ${model}${provider === "opencode" ? "" : " --effort low"} --permission yolo --task "Run this shell command and nothing else: chariox kernels; echo CLI-EXIT=$? . Reply with the CLI-EXIT line as your final answer."`), "cli")
    await until(async () => !!(await node("wc")), "wc in the tree", 120000)
    const wc = (await node("wc")).agent_id
    const end = await finished(wc, seq, "cli")
    cell("3-cli-in-leased-shell", !!end && JSON.stringify(end).includes("CLI-EXIT=0"), { event: end?.[0], node: await node("wc") })
  }
  if (wanted.has("delete")) {
    await parent(run(`agent spawn w2 --kernel ${B} --provider ${provider} --model ${model}${provider === "opencode" ? "" : " --effort low"} --permission yolo --task "Run this shell command: sleep 900 . Then reply W2."`), "spawn-w2")
    await until(() => workerProcesses("sleep 900").length > 0, "w2 sleeping on the worker", 240000)
    await task("Run this shell command: sleep 899 . When it ends reply W1SLEEP.", "delete-w1-busy", "sleep 899")
    const w1RunningBeforeDelete = workerProcesses("sleep 899")
    await parent(run("agent delete w1"), "delete-w1")
    await until(async () => !(await node("w1")) && workerProcesses("sleep 899").length === 0, "w1 gone on home and worker", 120000).catch(() => {})
    const w1NodeAfterDelete = await node("w1")
    const w1ProcessesAfterDelete = workerProcesses("sleep 899")
    const w2ProcessesAfterDelete = workerProcesses("sleep 900")
    cell(
      "10a-delete-child-ends-it-home-and-worker",
      evaluateDeleteChildCell({ w1RunningBeforeDelete, w1NodeAfterDelete, w1ProcessesAfterDelete, w2ProcessesAfterDelete }),
      { w1RunningBeforeDelete, w1ProcessesAfterDelete, w2ProcessesAfterDelete, tree: await tree() },
    )
    await a.rpc({ DestroyAgent: { session_id: room.id, agent_id: room.agent } }).catch(e => record("destroy parent", { error: String(e) }))
    try { await until(() => workerProcesses("sleep 900").length === 0, "w2 run stopped on worker", 180000) } catch {}
    cell("10b-parent-delete-cascades-to-worker-run", workerProcesses("sleep 900").length === 0, { left: workerProcesses("sleep 900") })
  }
} catch (error) {
  record("drill-error", { error: String(error?.stack ?? error) })
  cells.push({ name: "drill", result: "ERROR", error: String(error) })
} finally {
  save("cells.json", cells)
  save("parent-inbox.json", inbox())
  // Kernel logs and the worker's provider rollouts: what a FAIL needs to be explained.
  for (const [name, k] of [["a", a], ["b", b]]) {
    try { execFileSync("cp", ["-r", `${k.dir}/logs`, `${drill.evidence}/logs-${name}`]) } catch (e) { record("keep logs", { name, error: String(e) }) }
    try {
      const rollouts = execFileSync("find", [k.dir, "-name", "rollout-*.jsonl"]).toString().trim().split("\n").filter(Boolean)
      for (const f of rollouts) execFileSync("cp", [f, `${drill.evidence}/${name}-${f.split("/").pop()}`])
    } catch (e) { record("keep rollouts", { name, error: String(e) }) }
  }
  await drill.cleanup()
}
console.log(JSON.stringify(cells.map(c => `${c.name}: ${c.result}`)))
if (cells.some(c => c.result !== "PASS")) process.exitCode = 1
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main()
}
