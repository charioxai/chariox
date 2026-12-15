// Rows 1034 and 719: a provider's usage refusal of one model leaves the rest of the account
// usable, and the next turn asks the provider again instead of a mark the kernel kept.
// Run under a private systemd service with a clean environment and an approved Claude account
// (CLAUDE_TOKEN_FILE, default /root/.claude-lanes/oauth-token.chariox):
//   node scripts/drills/usage-refusal-scope.mjs --state-root ~/.chariox/dev/<task>/drill \
//     --evidence-dir <dir> --kernel-binary <kernel> --relay-binary <relay> \
//     [--refused-model claude-fable-5-2]
// The refused model must be one Claude refuses on the account for usage (for example Fable
// without usage credits); the drill records NOT RUN when Claude answers it instead.
// Cells:
//   M  (1034) An agent on the refused model gets Claude's own usage refusal. An agent on Haiku,
//      on the same account, is then admitted and answers; the account keeps the refusal under
//      the refused model only.
//   S  (719) An agent whose primary is the refused model and whose substitute is Haiku: its
//      first turn is refused and finishes on Haiku; its second turn asks the primary again
//      (the substitute takes over only after the provider refused it once more).
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { join } from "node:path"
import { submitPromptRequest } from "../../packages/kernel-client/dist/ipc-requests.js"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "claude")
const refusedModel = flags.get("--refused-model") ?? "claude-fable-5-2"
const d = await createDrill(flags, { copyClaudeAccount: false })
const { a, room, profile, model, record, save } = d
const results = { refusedModel, otherModel: model, cells: {} }

const history = sql => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", join(a.dir, "chariox/history/operational.db"), sql]).toString() || "[]")
const rowsOf = (agent, since) => history(`SELECT sequence, kind, text FROM public_history WHERE agent_id='${agent}' AND sequence > ${since} ORDER BY sequence`)
const lastSequence = () => history("SELECT COALESCE(MAX(sequence), 0) AS n FROM public_history")[0].n
// Kernel notices are history events of kind `notice`; `seen` excludes those of earlier turns.
const notices = () => history(`SELECT json_extract(event_json,'$.content') AS text FROM history_events WHERE kind='notice' ORDER BY sequence`).map(r => String(r.text ?? ""))
const substituteNotices = seen => notices().slice(seen).filter(text => text.includes("This turn runs on"))
const usage = async () => (await a.rpc({ GetProviderAccountProfile: { provider: "claude", account_profile: profile } })).ProviderAccountProfile.profile.usage
const settled = async agent => {
  const prompt = (await a.rpc({ GetSessionState: { session_id: room.id } })).SessionState.session.prompt_states?.[agent]
  return !prompt?.active_prompt && !prompt?.queued_prompts?.length
}
// One turn of `agent`: refused at submission, or settled with every public row it wrote.
async function turn(agent, text, label) {
  const since = lastSequence()
  try { await a.rpc(submitPromptRequest(room.id, room.attachment, agent, text, [])) }
  catch (error) { record(`${label}-refused`, { error: error.message }); return { refused: error.message, rows: [], since } }
  await until(() => settled(agent), `${label} settles`, 300000)
  const rows = rowsOf(agent, since)
  record(`${label}-settled`, { rows: rows.map(r => `${r.kind}: ${String(r.text).slice(0, 160)}`) })
  return { refused: null, rows, since }
}
const said = (result, marker) => result.rows.some(r => r.kind === "provider_output" && String(r.text).includes(marker))
const usageRefusal = result => result.rows.some(r => /usage credits|hit your|usage limit/i.test(String(r.text)))
const spawn = async alias => (await a.rpc({ SpawnAgent: { session_id: room.id, alias, provider: "claude", account_profile: profile, model: refusedModel, effort: "low", permission_level: "yolo", worktree_id: null, no_subscribe: true } })).AgentSpawned.agent.id

try {
  // Cell M: Claude refuses the refused model; the room's Haiku agent on the same account runs.
  const refusedAgent = await spawn("refused-model")
  const refused = await turn(refusedAgent, "Reply with exactly REFUSED-MODEL-OK and nothing else. Do not use tools.", "M-refused-model")
  save("M-usage-after-refusal.json", await usage())
  if (refused.refused || !usageRefusal(refused)) {
    results.cells.M = { verdict: "NOT RUN", why: refused.refused ? `submission refused: ${refused.refused}` : `${refusedModel} was not refused for usage on this account` }
  } else {
    const other = await turn(room.agent, "Reply with exactly OTHER-MODEL-OK and nothing else. Do not use tools.", "M-other-model")
    const meters = (await usage()).meters ?? []
    const refusalMeters = meters.filter(m => m.source === "provider.refusal").map(m => ({ id: m.meter_id, scope: m.scope, state: m.state }))
    const scoped = refusalMeters.length > 0 && refusalMeters.every(m => m.scope === "model" && m.id.startsWith("provider_refusal/"))
    // Claude itself refusing the other model means the whole account is used up: the kernel
    // asked the provider, as it should, but the account cannot show another model running.
    const verdict = other.refused ? "FAIL"
      : said(other, "OTHER-MODEL-OK") ? (scoped && refusalMeters.every(m => m.id === `provider_refusal/${refusedModel}`) ? "PASS" : "FAIL")
      : usageRefusal(other) && scoped ? "NOT RUN" : "FAIL"
    results.cells.M = { verdict, why: verdict === "NOT RUN" ? "Claude refused the other model too: the account's usage is used up for every model" : undefined, otherRefused: other.refused, otherAnswered: said(other, "OTHER-MODEL-OK"), refusalMeters }
  }
  record("cell-M", results.cells.M)

  // Cell S: the second turn of an agent whose primary was refused starts on that primary again.
  if (!results.cells.M.why?.startsWith("submission") && !results.cells.M.why?.includes("was not refused")) {
    const primary = await spawn("primary-with-substitute")
    await a.rpc({ UpdateAgentSubstitutes: { session_id: room.id, agent_id: primary, action: { Add: { provider: "claude", model, account_profile: profile } } } })
    const beforeFirst = notices().length
    const first = await turn(primary, "Reply with exactly FIRST-TURN-OK and nothing else. Do not use tools.", "S-first")
    const firstNotices = substituteNotices(beforeFirst)
    const beforeSecond = notices().length
    const second = await turn(primary, "Reply with exactly SECOND-TURN-OK and nothing else. Do not use tools.", "S-second")
    const secondNotices = substituteNotices(beforeSecond)
    // The rerun after the provider refused names the failed primary; an admission that kept the
    // substitute names the account refusal instead.
    const askedPrimary = secondNotices.some(n => n.includes(`because ${refusedModel} failed`))
    const pass = said(first, "FIRST-TURN-OK") && !second.refused && said(second, "SECOND-TURN-OK") && askedPrimary
    const verdict = pass ? "PASS" : results.cells.M.verdict === "NOT RUN" && !first.refused && !second.refused ? "NOT RUN" : "FAIL"
    results.cells.S = { verdict, firstNotices, secondNotices, secondRefused: second.refused, firstAnswered: said(first, "FIRST-TURN-OK"), secondAnswered: said(second, "SECOND-TURN-OK") }
    record("cell-S", results.cells.S)
  }
  save("usage-final.json", await usage())
} finally {
  save("results.json", results)
  await d.cleanup()
}
assert.ok(Object.values(results.cells).every(cell => cell.verdict !== "FAIL"), JSON.stringify(results.cells))
