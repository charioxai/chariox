// Row 853: a local delivery failure whose turn cannot be ended at first is ended by its own retry.
// A real dispatch failure (a queued turn whose skill was turned off before it started) meets a
// store that rejects only that turn's end. The turn stays held; once the store accepts the write
// again the retry ends it failed and the next prompt runs to its answer, with no Stop or restart.
// Run under a private systemd unit with a clean environment (OpenCode's account-free model):
//   node scripts/drills/failed-delivery-settlement.mjs --state-root ~/.chariox/dev/<task>/drill \
//     --evidence-dir <dir> --kernel-binary <kernel> --relay-binary <relay>
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "opencode")
const drill = await createDrill(flags)
const { a, room, record, save } = drill
const store = join(a.dir, "chariox/state.db")
const history = join(a.dir, "chariox/history/operational.db")
const sql = (db, statement) => execFileSync("sqlite3", ["-json", db, statement]).toString()
const prompts = async () => (await drill.state()).prompt_states?.[room.agent] ?? {}
const replies = () => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", history,
  `SELECT text FROM public_history WHERE agent_id = '${room.agent}' AND kind = 'provider_output' ORDER BY sequence`]).toString() || "[]")
  .map(row => row.text)
const skills = async request => (await a.rpc({ SkillsV2: request })).SkillsV2.result
const publish = async (revision, actions) => {
  const mutation = { scope: { kind: "chariox" }, expected_revision: revision, actions }
  const preview = await skills({ action: "preview", mutation })
  return skills({ action: "mutate", mutation, review_receipt_id: preview.review_receipt.id })
}
const trigger = "row853_reject_skill_turn_end"

try {
  const installed = await publish((await skills({ action: "catalog", project_id: null, agent_id: null })).revision, [{
    action: "install",
    source: { kind: "content", skill_md: "---\nname: row853-review\ndescription: Row 853 drill skill\n---\nReply SKILL-RAN.\n" },
    collision: { action: "reject" },
    package_id: null,
  }])
  const skillId = installed.changed_skill_ids[0]
  record("skill-installed", { skillId, revision: installed.revision })

  await drill.submit("Without using tools, write the numbers 1 to 400, one per line, then reply BUSY-DONE.")
  await until(async () => (await prompts()).active_prompt, "the busy turn starts")
  await skills({
    action: "submit", session_id: room.id, attachment_id: room.attachment, target_agent_id: room.agent,
    prompt: "Use the row853-review skill.", attachments: [],
    selections: [{ source: "chariox", skill_id: skillId, name: "row853-review", catalog_revision: installed.revision }],
  })
  await drill.submit("Reply NEXT-OK as your final answer. Do not use tools.")
  const queued = (await prompts()).queued_prompts ?? []
  assert.equal(queued.length, 2, `two prompts wait behind the busy turn: ${JSON.stringify(queued)}`)
  const [skillTurn, next] = queued.map(prompt => prompt.id)
  const off = await publish(installed.revision, [{ action: "set_state", skill_id: skillId, state: "off" }])
  record("skill-turned-off-while-queued", { skillTurn, next, revision: off.revision })

  // Only the skill turn's end is rejected: its removal append names it as the ended turn.
  const install = `CREATE TRIGGER ${trigger} BEFORE INSERT ON durable_state_events
    WHEN NEW.kind = 'session.prompt_state.updated'
      AND json_extract(NEW.payload_json, '$.ended_turn.prompt.id') = '${skillTurn}'
    BEGIN SELECT RAISE(FAIL, 'row 853 drill: the store rejects this turn''s end'); END;`
  sql(store, install)
  record("store-trigger-installed", { db: store, sql: install })

  await until(async () => (await prompts()).active_prompt?.id === skillTurn, "the busy turn ends and the skill turn starts", 300000)
  // Held: its end cannot be written, so it stays the agent's turn and nothing runs behind it.
  await delay(15000)
  const held = await prompts()
  save("held.json", held)
  assert.equal(held.active_prompt?.id, skillTurn, "the failed turn stays held while its end cannot be written")
  assert.deepEqual((held.queued_prompts ?? []).map(prompt => prompt.id), [next], "nothing is promoted behind it")
  assert(!replies().some(text => text.includes("NEXT-OK")), "the next prompt has not run")
  record("turn-held-while-store-rejects", { active: held.active_prompt?.id, queued: next })

  sql(store, `DROP TRIGGER ${trigger};`)
  record("store-trigger-dropped", { sql: `DROP TRIGGER ${trigger};` })
  await until(async () => (await prompts()).active_prompt?.id !== skillTurn, "the retry ends the failed turn", 60000)
  await until(() => replies().some(text => text.includes("NEXT-OK")), "the next prompt runs to its answer", 300000)
  const settlement = JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", history,
    `SELECT event_json FROM history_events WHERE agent_id = '${room.agent}' AND prompt_id = '${skillTurn}' AND kind = 'provider_status' ORDER BY sequence`]).toString() || "[]")
    .map(row => JSON.parse(row.event_json))
  save("skill-turn-settlement.json", settlement)
  const text = JSON.stringify(settlement)
  assert(/failed/i.test(text), `the skill turn ends failed: ${text.slice(0, 600)}`)
  assert(/turned off/i.test(text), `with the reason it could not start: ${text.slice(0, 600)}`)
  const triggers = sql(store, `SELECT name FROM sqlite_master WHERE type = 'trigger' AND name = '${trigger}';`).trim()
  assert(!triggers || triggers === "[]", "the drill's trigger is gone")
  save("results.json", { skillTurn, next, replies: replies(), stops: 0, restarts: 0 })
  record("failed-delivery-settled-by-retry-pass", { skillTurn, next })
} finally {
  try { sql(store, `DROP TRIGGER IF EXISTS ${trigger};`) } catch (error) { console.error(`trigger cleanup: ${error.message}`) }
  await drill.cleanup()
}
