// Row 818: a prompt sent right after a stopped Claude turn is its own turn, carried to its end.
// Run under a private systemd unit with a clean environment and an approved Claude account
// (CLAUDE_TOKEN_FILE, default /root/.claude-lanes/oauth-token.chariox):
//   node scripts/drills/claude-stop-resend.mjs --state-root ~/.chariox/dev/<task>/drill \
//     --evidence-dir <dir> --kernel-binary <kernel> --relay-binary <relay> --cells S|Q \
//     [--stop-at text|tool]
// Cells:
//   S  Stop the agent's turn by its prompt id (the TUI's CancelActivePrompt) once it has written
//      output, and at once send a prompt running a 720 s command, then `echo SLEPT-OK`. The first
//      turn settles once, cancelled. The second stays active and waits on the Bash tool for the
//      whole wait, no provider-stall card is raised, and it settles once, completed, after the
//      command, with SLEPT-OK. --stop-at text (default) stops the first turn while Claude writes text, so
//      the kernel interrupts and keeps the same Claude run; --stop-at tool stops it while its
//      Bash tool runs, which replaces the run. Claude's Bash tool refuses a plain `sleep`, so
//      waits are `timeout N tail -f /dev/null`.
//   Q  (alone) the agent's Claude process is SIGSTOPped mid-turn before any tool: the
//      provider-stall card still appears; the still-stopped process and its still-active,
//      unsettled turn get SIGCONT, and that turn writes more, settles once, completed, with
//      QUIET-OK, and the card closes. The
//      kernel's own Claude turn watchdog (60 s) would retry the silent turn first, so this cell
//      raises it past the card's 10 minutes with CHARIOX_CLAUDE_TURN_STALL_TIMEOUT_MS.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { cancelActivePromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "claude")
const cells = [flags.get("--cells")]
assert(["S", "Q"].includes(cells[0]), "--cells is S or Q")
const stopAt = flags.get("--stop-at") ?? "text"
assert(["text", "tool"].includes(stopAt), "--stop-at is text or tool")
const kernelEnvironment = cells[0] === "Q" ? { CHARIOX_CLAUDE_TURN_STALL_TIMEOUT_MS: String(30 * 60000) } : {}
const d = await createDrill(flags, { copyClaudeAccount: false, kernelEnvironment })
const { a, room, provider, model, evidence, record, save } = d
const results = {}

const history = sql => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", join(a.dir, "chariox/history/operational.db"), sql]).toString() || "[]")
const promptOf = nonce => history(`SELECT json_extract(document_json,'$.turn_id') AS id FROM public_history WHERE kind='user_prompt' AND text LIKE '%${nonce}%'`)[0]?.id ?? null
const settlements = id => history(`SELECT COUNT(*) AS n FROM history_events WHERE prompt_id='${id}' AND json_extract(event_json,'$.metadata.prompt_settled_at_ms') IS NOT NULL`)[0].n
// How each settlement of the turn ended: completed, cancelled or failed.
const settledAs = id => history(`SELECT json_extract(event_json,'$.metadata.prompt_settlement_status') AS status FROM history_events WHERE prompt_id='${id}' AND json_extract(event_json,'$.metadata.prompt_settled_at_ms') IS NOT NULL ORDER BY sequence`).map(r => r.status)
const replies = id => history(`SELECT text FROM public_history WHERE kind='provider_output' AND json_extract(document_json,'$.turn_id')='${id}'`).map(r => r.text)
const stallTraces = () => history(`SELECT COUNT(*) AS n FROM history_events WHERE event_json LIKE '%provider-stall-%'`)[0].n
// One look at the agent as the kernel projects it: its exact turn, what it waits on, its stall cards.
async function sample(start) {
  const view = (await a.rpc({ GetSessionState: { session_id: room.id } })).SessionState
  const prompt = view.session.prompt_states?.[room.agent]?.active_prompt
  const activity = view.agent_activity?.[room.agent] ?? {}
  const wait = activity.liveness?.waiting_on
  return {
    t: Math.round((Date.now() - start) / 1000),
    prompt: prompt?.id ?? prompt?.prompt_id ?? null,
    turn: activity.active_turn?.prompt_id ?? null,
    status: activity.status ?? null,
    waiting: wait ? `${wait.kind}:${wait.detail ?? ""}` : null,
    stalled: activity.liveness?.stalled ?? false,
    cards: (view.session.active_interactions ?? []).map(i => i.id).filter(id => id?.startsWith("provider-stall-")),
  }
}
const idle = async () => !(await d.state()).prompt_states?.[room.agent]?.active_prompt
const bashOf = sampleValue => sampleValue.waiting?.startsWith("tool:") && /bash/i.test(sampleValue.waiting)

async function cellS() {
  const first = `S1-${Date.now()}`, second = `S2-${Date.now()}`
  await d.submit(stopAt === "tool"
    ? `${first}: run exactly this command with your Bash tool, in the foreground, with timeout 900000 ms: timeout 600 tail -f /dev/null . Then reply DONE1. Run nothing else.`
    : `${first}: without using any tools, write a 3000-word story about a lighthouse keeper, then end with DONE1.`)
  const start1 = Date.now()
  // Stop the first prompt's own turn while Claude writes its answer (on its provider, with
  // output already streamed) or while its Bash tool runs.
  const ready = (s, id) => id && s.prompt === id && s.turn === id && (stopAt === "tool" ? bashOf(s) : s.waiting?.startsWith("provider:") && replies(id).length > 0)
  let running, firstPrompt
  try { await until(async () => { running = await sample(start1); firstPrompt ??= promptOf(first); return ready(running, firstPrompt) }, `the first turn reaches its ${stopAt}`, 180000) }
  catch (error) { record("S-first-last-sample", running); throw error }
  record("S-first-running", { ...running, replies: replies(firstPrompt).length })
  const stop = await a.rpc(cancelActivePromptRequest(room.id, room.attachment, room.agent, firstPrompt))
  await d.submit(`${second}: run exactly this command with your Bash tool, in the foreground (never in the background), with timeout 900000 ms: timeout 720 tail -f /dev/null; echo SLEPT-OK . Your final answer is the command's output, SLEPT-OK. Run nothing else.`)
  const start = Date.now()
  record("S-stopped-and-resent", { stopAt, firstPrompt, stop: Object.keys(stop)[0], cancelled: stop.PromptCancelled?.cancellation?.prompt?.id ?? null })
  assert.equal(stop.PromptCancelled?.cancellation?.prompt?.id, firstPrompt, `Stop cancels the first turn: ${JSON.stringify(stop).slice(0, 400)}`)
  const timeline = []
  let promptId = null, settledAt = null
  while (Date.now() - start < (720 + 360) * 1000) {
    const now = await sample(start)
    timeline.push(now)
    promptId ??= promptOf(second)
    if (promptId && settledAt === null && settlements(promptId) > 0) settledAt = now.t
    if (settledAt !== null && replies(promptId).some(text => text.includes("SLEPT-OK")) && now.t >= 740) break
    if (settledAt !== null && now.t >= 720 + 120) break
    await delay(2000)
  }
  save("S-timeline.json", timeline)
  const during = timeline.filter(s => s.t >= 60 && s.t <= 715)
  const kinds = {}
  for (const s of during) kinds[s.waiting ?? "none"] = (kinds[s.waiting ?? "none"] ?? 0) + 1
  const result = {
    firstPrompt, firstSettledAs: settledAs(firstPrompt), firstReply: replies(firstPrompt).join("\n").slice(-200),
    promptId, settledAfterS: settledAt, settledAs: promptId ? settledAs(promptId) : null,
    reply: promptId ? replies(promptId).join("\n").slice(-400) : null,
    stallCardSamples: timeline.filter(s => s.cards.length).length,
    stalledSamples: timeline.filter(s => s.stalled).length,
    stallHistoryEvents: stallTraces(),
    waitingOnDuringSleep: kinds,
    inactiveDuringSleep: during.filter(s => s.prompt !== promptId).length,
    samples: timeline.length,
  }
  results.S = result; save("S-result.json", result); record("S-observed", result)
  assert.deepEqual(result.firstSettledAs, ["cancelled"], "the stopped first turn settles once, as cancelled")
  assert(!result.firstReply.includes("DONE1"), "the first turn was stopped before it finished")
  assert(promptId, "the second prompt reached the kernel")
  assert.equal(result.inactiveDuringSleep, 0, "the second turn stays active for the whole sleep")
  assert(settledAt !== null && settledAt >= 720, `the second turn settles after the command (settled at ${settledAt}s)`)
  assert(during.length > 0 && during.every(bashOf), "the agent waits on its Bash tool for the whole sleep")
  assert.equal(result.stallCardSamples + result.stalledSamples + result.stallHistoryEvents, 0, "no provider-stall card for the agent")
  assert.deepEqual(result.settledAs, ["completed"], "the second turn settles exactly once, completed")
  assert(/SLEPT-OK/.test(result.reply ?? ""), "its reply is SLEPT-OK")
}

// The agent's own Claude process under the drill's kernel: the deepest launch carrying --settings.
function claudeProcess() {
  const kernel = JSON.parse(readFileSync(join(evidence, "steps.json"), "utf8")).find(s => s.name === "started" && s.label === "a").pid
  assert(Number.isSafeInteger(kernel) && kernel > 1)
  const parent = new Map(), argv = new Map()
  for (const entry of readdirSync("/proc").filter(name => /^\d+$/.test(name))) {
    try {
      parent.set(Number(entry), Number(readFileSync(`/proc/${entry}/stat`, "utf8").split(") ")[1].split(" ")[1]))
      argv.set(Number(entry), readFileSync(`/proc/${entry}/cmdline`, "utf8").split("\0"))
    } catch {}
  }
  const under = (pid, ancestor) => { for (let p = parent.get(pid); p > 1; p = parent.get(p)) if (p === ancestor) return true; return false }
  const launches = [...argv].filter(([pid, args]) => under(pid, kernel) && args.includes("--settings") && args.includes("stream-json")).map(([pid]) => pid)
  const deepest = launches.filter(pid => !launches.some(other => other !== pid && under(other, pid)))
  assert.equal(deepest.length, 1, `one Claude process under kernel ${kernel}: ${launches}`)
  const pid = deepest[0]
  assert(pid > 1 && under(pid, kernel))
  return { pid, kernel, argv0: argv.get(pid)[0] }
}

// The process state letter (T = stopped), or "gone".
const processState = pid => { try { return readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1][0] } catch { return "gone" } }

async function cellQ() {
  await until(idle, "the agent is idle before Q", 600000)
  const nonce = `Q-${Date.now()}`
  await d.submit(`${nonce}: without using any tools, write a 3000-word essay about lighthouses, then end with QUIET-OK.`)
  const start = Date.now()
  let now
  // Mid-turn: Claude has started and streams the essay (a Claude that never started is ended by
  // the kernel's start check instead).
  await until(async () => {
    now = await sample(start)
    const id = promptOf(nonce)
    return id && now.turn === id && now.waiting?.startsWith("provider:") && replies(id).length > 0
  }, "the Q turn streams its answer", 180000)
  const target = claudeProcess()
  process.kill(target.pid, "SIGSTOP")
  const stoppedAt = Date.now()
  record("Q-sigstop", { ...target, at: now })
  const timeline = []
  let cardAt = null, card = null, resumedAt = null, settledAt = null, closedAt = null, promptId = null, replyCharsAtResume = null
  try {
    while (Date.now() - start < 30 * 60000) {
      now = { ...await sample(start), provider: processState(target.pid) }; timeline.push(now)
      promptId ??= promptOf(nonce)
      if (cardAt === null && now.cards.length) { cardAt = now.t; card = now.cards[0] }
      if (cardAt !== null && resumedAt === null) {
        // Resume only the paused turn: the same stopped process, its turn still active and unsettled.
        const before = { provider: now.provider, turn: now.turn, prompt: now.prompt, settledAs: settledAs(promptId), replyChars: replies(promptId).join("").length }
        record("Q-before-sigcont", { card, cardAt, ...before })
        assert.equal(before.provider, "T", `the Claude process ${target.pid} is still stopped`)
        assert(now.turn === promptId && now.prompt === promptId, `the Q turn is still active: ${JSON.stringify(now)}`)
        assert.deepEqual(before.settledAs, [], "the Q turn is unsettled before SIGCONT")
        process.kill(target.pid, "SIGCONT")
        resumedAt = now.t; replyCharsAtResume = before.replyChars
      }
      if (resumedAt === null && Date.now() - stoppedAt > 14 * 60000) break
      if (resumedAt !== null && settledAt === null && promptId && settlements(promptId) > 0) settledAt = now.t
      if (settledAt !== null && closedAt === null && !now.cards.includes(card)) closedAt = now.t
      if (closedAt !== null) break
      await delay(2000)
    }
  } finally {
    if (resumedAt === null && processState(target.pid) === "T") process.kill(target.pid, "SIGCONT")
    save("Q-timeline.json", timeline)
  }
  const reply = promptId ? replies(promptId).join("\n") : ""
  const result = { promptId, pid: target.pid, stoppedAtS: Math.round((stoppedAt - start) / 1000), cardAtS: cardAt, card, resumedAtS: resumedAt, settledAtS: settledAt, cardClosedAtS: closedAt, settledAs: promptId ? settledAs(promptId) : null, replyCharsAtResume, replyChars: reply.length, reply: reply.slice(-200) }
  results.Q = result; save("Q-result.json", result); record("Q-observed", result)
  assert(cardAt !== null, "a provider-stall card appears for the silent provider")
  assert(settledAt !== null, "the turn ends after the provider resumes")
  assert.deepEqual(result.settledAs, ["completed"], "the resumed turn settles exactly once, completed")
  assert(result.replyChars > replyCharsAtResume, "the resumed turn wrote more of its answer")
  assert(reply.includes("QUIET-OK"), "its final reply ends the essay with QUIET-OK")
  assert(closedAt !== null, "the stall card closes")
}

try {
  for (const cell of cells) {
    try { await (cell === "S" ? cellS() : cellQ()); results[cell].pass = true }
    catch (error) { results[cell] = { ...results[cell], pass: false, error: error.message }; record(`${cell}-FAIL`, { error: error.message }) }
  }
  save("result.json", { provider, model, results })
  record(cells.every(cell => results[cell].pass) ? "PASS" : "FAIL", results)
  process.exitCode = cells.every(cell => results[cell].pass) ? 0 : 1
} finally {
  try { execFileSync("cp", ["-r", join(a.dir, "logs"), join(evidence, "kernel-a-logs")]) }
  finally { await d.cleanup() }
}
