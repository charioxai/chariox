// Live cells for reply requests read during other work (rows 31, 515), a batch inbox acknowledgement under load
// (row 780) and a dismissed child card's decision event (row 684), on one private kernel.
// usage: node scripts/drills/reply-ack-dismiss-cells.mjs --kernel-binary <path> --state-root /root/.chariox/dev/<lane>/...
//   --evidence-dir <dir> --cell 31|515|780|684 [--model claude-haiku-5-5]
// 31 and 515 use a real Claude agent as the receiver (CLAUDE_TOKEN_FILE, product credential enrollment); the asker,
// and every agent in 684 and 780, is the private dev-stub runtime MCP fixture: the drill makes that agent's own runtime
// tool calls in a turn that stays open, since those cells do not depend on what a model decides.
//  31  the receiver reads the request with events.inbox, does not acknowledge it, and ends its turn after (31a) sending the
//      asker a plain message or (31b) sending nothing: the request settles at that turn's end, answered by the message
//      or as no answer.
//  515 the receiver reads and acknowledges the request, sends the asker a plain message and ends its turn: the message
//      is the answer.
//  780 eight agents each read 1000 messages (the open-message cap is 1024), then all acknowledge `through` at once:
//      each gets its exact finite result within 10 s.
//  684 a child blocks with a question its parent holds; the person dismisses the card; the parent's decision event then
//      acknowledges once by sequence.
import { execFileSync } from "node:child_process"
import { createHash, randomBytes } from "node:crypto"
import { existsSync, readFileSync, writeFileSync } from "node:fs"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { setTimeout as delay } from "node:timers/promises"
import { bindProviderMcpFixture } from "../../apps/cli/scripts/lib/provider-mcp-fixture.mjs"
import { LocalIpcClient } from "../../packages/kernel-client/dist/ipc.js"
import * as requests from "../../packages/kernel-client/dist/ipc-requests.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"

function parseToolPayload(raw) {
  if (raw == null) return null
  if (typeof raw === "string") {
    try { return parseToolPayload(JSON.parse(raw)) } catch { return null }
  }
  if (Array.isArray(raw)) {
    for (const block of raw) {
      const parsed = parseToolPayload(typeof block === "object" && block ? (block.text ?? block) : block)
      if (parsed && typeof parsed === "object") return parsed
    }
    return null
  }
  return typeof raw === "object" ? raw : null
}

/** The chariox tools an agent called, in order, from the provider tool entries of its history outline. */
export function chariToolCalls(outline, promptId = null) {
  const byId = new Map()
  const recordEntry = value => {
    if (!value || typeof value !== "object") return
    if (value.kind !== "provider_tool" || typeof value.text !== "string") return
    let tool
    try { tool = JSON.parse(value.text) } catch { return }
    if (!tool.tool?.startsWith("mcp__chariox__chariox_") || !tool.id) return
    const prev = byId.get(tool.id)
    const status = tool.status ?? prev?.status ?? "running"
    // Prefer completed/error snapshot fields over the initial running snapshot.
    const preferNew = !prev || (prev.status === "running" && status !== "running") || (tool.output !== undefined && prev.output === undefined) || (tool.error !== undefined && prev.error === undefined)
    byId.set(tool.id, {
      id: tool.id,
      at: Math.min(prev?.at ?? Infinity, Number.isFinite(tool.started_at_ms) ? tool.started_at_ms : Infinity),
      name: tool.tool.slice("mcp__chariox__chariox_".length),
      status: preferNew ? status : prev.status,
      input: (preferNew ? tool.input : prev.input) ?? prev?.input ?? tool.input ?? null,
      output: (preferNew ? tool.output : prev.output) ?? prev?.output ?? tool.output ?? null,
      error: (preferNew ? tool.error : prev.error) ?? prev?.error ?? tool.error ?? null,
    })
  }
  const walk = value => {
    if (Array.isArray(value)) return value.forEach(walk)
    if (!value || typeof value !== "object") return
    recordEntry(value)
    Object.values(value).forEach(walk)
  }
  if (promptId && Array.isArray(outline?.agents)) {
    for (const agent of outline.agents) {
      const blobsById = new Map((agent.prefetched_blobs ?? []).map(b => [b.blob_id, b.entries ?? []]))
      for (const turn of agent.turns ?? []) {
        if (turn.prompt_id !== promptId) continue
        walk(turn.entries ?? [])
        for (const blob of turn.blobs ?? []) walk(blobsById.get(blob.blob_id) ?? [])
      }
    }
  } else {
    walk(outline)
  }
  return [...byId.values()].sort((a, b) => a.at - b.at)
}

function inboxOutputContainsSequence(output, sequence) {
  const target = Number(sequence)
  const payload = parseToolPayload(output)
  if (!payload) return false
  if (Array.isArray(payload.events)) return payload.events.some(e => Number(e?.sequence) === target)
  if (Number(payload.sequence) === target) return true
  return false
}

function ackTargetsSequence(call, sequence) {
  if (call.status === "error") return false
  const target = Number(sequence)
  const input = call.input ?? {}
  if (input.handled !== true) return false
  const targeted = Number(input.sequence) === target || (Number.isFinite(Number(input.through)) && Number(input.through) >= target)
  if (!targeted) return false
  if (call.output == null) return call.status === "completed"
  const parsed = parseToolPayload(call.output)
  if (!parsed) return false
  if (Number(parsed.acknowledged) === target) return true
  if (Array.isArray(parsed.acknowledged)) return parsed.acknowledged.some(n => Number(n) === target)
  return false
}

const MAX_BLOB_CONTENTS_PER_REQUEST = 64

/** Fetch any missing `provider_tool` blobs for the target turn so `verifyReplyScript` sees older turns' tool calls. */
export async function hydrateOutlineToolBlobs(outline, { rpc, sessionId, promptId = null }) {
  if (!outline || !Array.isArray(outline.agents)) return outline
  const agents = []
  for (const agent of outline.agents) {
    const existing = Array.isArray(agent.prefetched_blobs) ? agent.prefetched_blobs : []
    const prefetchedIds = new Set(existing.map(b => b?.blob_id).filter(Boolean))
    const missingIds = []
    const seenMissing = new Set()
    for (const turn of agent.turns ?? []) {
      if (promptId && turn.prompt_id !== promptId) continue
      for (const blob of turn.blobs ?? []) {
        if (blob?.kind !== "provider_tool" || !blob.blob_id) continue
        if (prefetchedIds.has(blob.blob_id) || seenMissing.has(blob.blob_id)) continue
        seenMissing.add(blob.blob_id)
        missingIds.push(blob.blob_id)
      }
    }
    if (!missingIds.length) {
      agents.push(agent)
      continue
    }
    const fetched = []
    for (let offset = 0; offset < missingIds.length; offset += MAX_BLOB_CONTENTS_PER_REQUEST) {
      const batch = missingIds.slice(offset, offset + MAX_BLOB_CONTENTS_PER_REQUEST)
      const response = await rpc(requests.getSessionHistoryBlobContentsRequest(sessionId, agent.agent_id, batch))
      const blobs = response?.SessionHistoryBlobContents?.blobs
      if (!Array.isArray(blobs)) {
        throw new Error(`GetSessionHistoryBlobContents returned unexpected response for agent ${agent.agent_id}`)
      }
      const returnedIds = new Set(blobs.map(b => b?.blob_id).filter(Boolean))
      const omitted = batch.filter(id => !returnedIds.has(id))
      if (omitted.length) {
        throw new Error(`GetSessionHistoryBlobContents omitted blob(s) for agent ${agent.agent_id}: ${omitted.join(", ")}`)
      }
      fetched.push(...blobs)
    }
    agents.push({
      ...agent,
      prefetched_blobs: [...existing, ...fetched],
    })
  }
  return { ...outline, agents }
}

export function verifyReplyScript(outline, { variant, sequence, promptId = null }) {
  const detailed = chariToolCalls(outline, promptId)
  const called = detailed.map(t => t.name)
  const readExactRequest = detailed.some(
    c => c.name === "events_inbox" && c.status !== "error" && inboxOutputContainsSequence(c.output, sequence),
  )
  const ackCalls = detailed.filter(c => c.name === "events_ack")
  const ackOk = variant === "515"
    ? ackCalls.some(c => ackTargetsSequence(c, sequence))
    : ackCalls.length === 0
  return { followed: readExactRequest && ackOk, readExactRequest, ackOk, called }
}

export function verifyDismissOutcome({ dismissed, first, second, sequence, after = null, cardAfter = null }) {
  const target = Number(sequence)
  return dismissed?.InteractionResponded?.outcome === "dismissed"
    && Boolean(first?.ok && Number(first.value?.acknowledged) === target)
    && Boolean(second?.ok && Number(second.value?.acknowledged) === target)
    && after === null
    && cardAfter === null
}

export function computeExitCode(results, caughtError = false) {
  return caughtError || results.some(r => r.result !== "PASS") ? 1 : 0
}

export async function runDrillLifecycle({ start, setup, run, onError, closeClients }) {
  const k = await start()
  let caughtError = false
  try {
    await setup(k)
    await run(k)
  } catch (error) {
    caughtError = true
    onError?.(k, error)
  } finally {
    await closeClients?.()
    await k.stop()
  }
  return { k, caughtError }
}

async function main() {
const { flags, need } = drillFlags(process.argv)
const evidence = need("--evidence-dir")
const cell = flags.get("--cell")
if (!["31", "515", "780", "684"].includes(cell)) throw new Error("--cell must be 31, 515, 780 or 684")
const model = flags.get("--model") ?? "claude-haiku-5-5"
const FIXTURE = "runtime-mcp-fixture"
const kernelBinary = need("--kernel-binary")
const stateRoot = need("--state-root")
const results = []
const clients = []
let k, home, save, verdict, query, session, tasks

/** A dev-stub fixture agent with a turn that stays open, driven through its own attachment and runtime MCP endpoint. */
async function fixtureAgent(room, agent, label, startTurn = null) {
  const client = new LocalIpcClient(`ws://127.0.0.1:${k.env.CHARIOX_KERNEL_PORT}/kernel`, { localAuthEnvironment: k.env, controlRequestRetryDeadlineMs: 1000 })
  clients.push(client)
  const send = async request => {
    const result = await client.send(request)
    if (result.Error) throw new Error(`refused ${Object.keys(request)[0]}: ${result.Error.code} ${result.Error.message ?? ""}`)
    return result
  }
  const attachment = (await send({ AttachToSession: { session_id: room, client_id: `rad-${label}`, capability_level: "FullTerminal" } })).SessionAttached.attachment.id
  let runId
  {
    const launched = await send(requests.launchProviderRunsRequest([{ sessionId: room, provider: "dev-stub", accountProfile: "default", model: FIXTURE, effort: "low", agentId: agent, native: { nativeTui: true } }], 1))
    runId = launched.ProviderRunsLaunchAccepted.provider_runs[0]?.provider_run?.id
    if (!runId) throw new Error(`fixture launch for ${label}: ${JSON.stringify(launched).slice(0, 400)}`)
  }
  const run = await until(async () => {
    const r = Object.values(await send(requests.getProviderRunRequest(runId)))[0]
    const value = r.provider_run ?? r
    return value.state === "Running" && value
  }, `${label} fixture running`, 60000)
  let subscription
  const { fixtureMcp } = bindProviderMcpFixture(run, {
    client: { send, subscribeToKernelEvents: (...args) => subscription ??= client.subscribeToKernelEvents(...args), onKernelEvent: client.onKernelEvent.bind(client) },
    requests, sessionId: room, attachmentId: attachment,
  })
  let task
  if (startTurn) {
    // A child is hidden from its Room's task list: its parent's prompt names the turn, and that prompt is the task.
    const started = await startTurn()
    k.note(`${label}-turn-started`, started)
    task = { work_id: started.prompt_id, prompt_id: started.prompt_id }
  } else {
    await send(requests.submitPromptRequest(room, attachment, agent, "Keep this fixture turn open.", []))
    task = await until(async () => (await tasks(room)).find(t => t.agent_id === agent && t.state === "working"), `${label} working task`, 60000)
      .catch(async error => { save(`${label}-state-at-timeout.json`, await session(room)); throw error })
  }
  let origin = task.prompt_id
  /** One runtime tool call of this agent; resolves to { ok, value | error, ms }. */
  async function call(name, args = {}, timeoutMs = 60000) {
    const started = Date.now()
    for (let attempt = 0; attempt < 3; attempt++) {
      const authority = name.startsWith("chariox.events.") ? { work_id: task.work_id, origin_prompt_id: origin }
        : name === "chariox.send_agent_message" ? { origin_prompt_id: origin } : {}
      const response = await fixtureMcp.call("tools/call", { name, arguments: { ...authority, ...args } }, { rawEnvelope: true, timeoutMs })
      const message = response.error?.message ?? (response.result?.isError ? response.result.content?.map(b => b.text).join("\n") : null)
      const renewed = message?.match(/origin_prompt_id is `([^`]+)`/) ?? message?.match(/current turn is `([^`]+)`/)
      if (renewed && renewed[1] !== origin) { origin = renewed[1]; continue }
      if (message) return { ok: false, error: message, ms: Date.now() - started }
      const text = response.result.content.find(block => block.type === "text")?.text ?? ""
      let value
      try { value = JSON.parse(text) } catch { value = text }
      return { ok: true, value, ms: Date.now() - started }
    }
    throw new Error(`${label}: the fixture turn changed repeatedly`)
  }
  /** A call that is safe to repeat (a read, or a send with an idempotency key) is repeated when the fixture's terminal
   * transport loses its result line. */
  const must = async (name, args, timeoutMs = 20000) => {
    for (let attempt = 1; ; attempt++) {
      try {
        const r = await call(name, args, timeoutMs)
        if (!r.ok) throw new Error(`${label} ${name}: ${r.error}`)
        return r.value
      } catch (error) {
        const lost = /fixture timed out|JSON/.test(String(error))
        if (!lost || attempt === 3) throw error
        k.note("fixture-result-lost", { label, name, attempt })
      }
    }
  }
  /** Read every open event of this agent. Small pages: the fixture answers through the terminal, which garbles results of about 24 KB. */
  async function readAll(limit = 10) {
    const events = []
    let after = 0
    for (;;) {
      const page = await must("chariox.events.inbox", { after, limit })
      events.push(...page.events)
      if (!page.more || !page.events.length) return events
      after = page.next_after ?? page.events.at(-1).sequence
    }
  }
  return { agent, task, attachment, call, must, readAll }
}

async function newRoom(alias) {
  const work = join(k.dir, "work", alias)
  execFileSync("mkdir", ["-p", work])
  const made = (await k.rpc({ CreateSession: { workspace_id: work, worktree_id: work, alias, agent_defaults: { provider: "dev-stub", model: FIXTURE, account_profile: "default", permission_level: "yolo" } } })).SessionCreated
  const owner = (await k.rpc({ AttachToSession: { session_id: made.session.id, client_id: "rad-owner", capability_level: "FullTerminal" } })).SessionAttached.attachment.id
  await k.client.subscribeToKernelEvents(made.session.id, owner)
  return { room: made.session.id, main: made.agent.id, owner, work }
}
async function spawnFixture(room, alias) {
  return (await k.rpc(requests.spawnAgentRequest(room, "dev-stub", alias, FIXTURE, undefined, "low", "build", "yolo", undefined, undefined, undefined, "default"))).AgentSpawned.agent.id
}

/** Rows 31 and 515: a real Claude receiver reads a reply request during its own turn. */
async function replyCells(variants) {
  const passphrase = randomBytes(24).toString("hex")
  await k.rpc({ CreateCredentialVault: { origin: { kind: "passphrase", passphrase } } })
  await k.rpc({ UnlockCredentialVault: { passphrase, duration: { kind: "until_kernel_stops" }, surface: "terminal" } })
  const tokenFile = process.env.CLAUDE_TOKEN_FILE
  if (!tokenFile) throw new Error("CLAUDE_TOKEN_FILE is required")
  await k.rpc({ SetProviderAccountCredential: { provider: "claude", account_profile: "default", value: readFileSync(tokenFile, "utf8").trim(), overwrite: true } })
  const profile = (await k.rpc({ GetProviderAccountProfile: { provider: "claude", account_profile: "default" } })).ProviderAccountProfile.profile.profile_id
  const { room, main, owner } = await newRoom(`reply-${cell}`)
  const asker = await fixtureAgent(room, main, "asker")
  k.note("asker-ready", { room, asker: main })
  for (const variant of variants) {
    const alias = `receiver-${variant}`
    const receiver = (await k.rpc({ SpawnAgent: { session_id: room, alias, provider: "claude", account_profile: profile, model, effort: "low", permission_level: "yolo" } })).AgentSpawned.agent.id
    const answer = `The answer is 4 (${variant}).`
    const middle = {
      "31a": `3) Do NOT call the chariox events ack tool. 4) Call the chariox send_agent_message tool with agent "${main}" and message exactly "${answer}" (leave urgent and reply_requested unset).`,
      "31b": `3) Do NOT call the chariox events ack tool and do NOT send any message to anyone.`,
      "515": `3) Call the chariox events ack tool with handled true and the sequence of the message from agent ${main}. 4) Call the chariox send_agent_message tool with agent "${main}" and message exactly "${answer}" (leave urgent and reply_requested unset).`,
    }[variant]
    const brief = `This is a scripted test. Do exactly these steps and nothing else. 1) Run the shell command \`sleep 20\` with your Bash tool in the foreground (not in the background) and wait for it to finish. 2) Call the chariox events inbox tool (chariox.events.inbox) once, with the work_id and origin_prompt_id from this turn's context. ${middle} Then end your turn with the single word DONE.`
    await k.rpc(requests.submitPromptRequest(room, owner, receiver, brief, []))
    const receiverTask = await until(async () => (await tasks(room)).find(t => t.agent_id === receiver && t.state === "working"), `${alias} working`, 180000)
    await delay(3000)
    const sent = await asker.must("chariox.send_agent_message", { agent: receiver, message: `What is 2+2? (${variant})`, reply_requested: true, idempotency_key: `ask-${variant}` })
    const source = `agent-event-${receiver}-${sent.sequence}`
    k.note("asked", { variant, receiver, sent })
    await until(async () => {
      const s = await session(room)
      const p = s.prompt_states?.[receiver]
      return !p?.active_prompt && !p?.queued_prompts?.length && !(s.agent_work ?? []).some(t => t.agent_id === receiver && t.state === "working")
    }, `${alias} turn ends`, 300000)
    k.note("receiver-turn-ended", { variant })
    await delay(20000)
    const occurrences = query(`SELECT occurrence_id,success,public_answer FROM agent_source_occurrences WHERE source_id='${source}'`)
    const request = query(`SELECT json_extract(payload,'$.state') AS state FROM agent_inbox WHERE sequence=${Number(sent.sequence)}`)[0]
    const askerEvents = await asker.readAll()
    const askerTask = (await tasks(room)).find(t => t.work_id === asker.task.work_id)
    const obligation = askerTask?.obligations?.find(o => o.resource_id === source || o.id?.includes(source))
    const rawOutline = (await k.rpc({ GetSessionHistoryOutline: { session_id: room, agent_ids: [receiver], latest_prompt_count: 4, include_prefetched_content: true } })).SessionHistoryOutline
    const outline = await hydrateOutlineToolBlobs(rawOutline, {
      rpc: k.rpc,
      sessionId: room,
      promptId: receiverTask.prompt_id,
    })
    save(`${variant}-receiver-history.json`, outline)
    // What the receiver really did: its chariox tool calls, in order, from its history.
    const check = verifyReplyScript(outline, { variant, sequence: sent.sequence, promptId: receiverTask.prompt_id })
    const called = check.called
    const followed = check.followed
    const reply = occurrences.find(o => o.occurrence_id === `reply-terminal-${sent.sequence}`)
    const publicAnswer = reply?.public_answer ?? ""
    const outcome = !reply ? "open" : publicAnswer.includes(answer) ? "answered" : publicAnswer.includes("no_answer") || publicAnswer.includes("No answer") ? "no_answer" : "other"
    const seen = askerEvents.filter(e => JSON.stringify(e).includes(source) || JSON.stringify(e).includes(answer)).map(e => ({ sequence: e.sequence, kind: e.kind, text: JSON.stringify(e.payload ?? e).slice(0, 400) }))
    const expected = variant === "31b" ? "no_answer" : "answered"
    save(`${variant}.json`, { receiver, sent, source, request, occurrences, obligation, askerEvents: seen, outcome, expected, receiver_called: called, receiver_read_request: check.readExactRequest, receiver_ack_ok: check.ackOk })
    verdict(`${cell}-${variant}`, followed && outcome === expected, { outcome, expected, receiver_called: called, receiver_read_request: check.readExactRequest, receiver_ack_ok: check.ackOk, receiver_followed_script: followed, request_state: request?.state, obligation_status: obligation?.status, asker_saw: seen.map(e => e.kind) })
  }
}

/** Row 780: concurrent `through` acknowledgements of large read batches. */
async function ackCell() {
  const { room, main } = await newRoom("ack-through")
  const ids = [main]
  const count = Number(flags.get("--agents") ?? 8)
  for (let i = 1; i < count; i++) ids.push(await spawnFixture(room, `acker-${i}`))
  const agents = []
  for (const [i, id] of ids.entries()) agents.push(await fixtureAgent(room, id, `acker-${i}`))
  const N = Number(flags.get("--messages") ?? 1000)
  await Promise.all(agents.map(async (from, i) => {
    const to = agents[(i + 1) % agents.length]
    for (let n = 0; n < N; n++) await from.must("chariox.send_agent_message", { agent: to.agent, message: `load ${i}-${n}`, idempotency_key: `load-${i}-${n}` })
  }))
  k.note("messages-sent", { per_agent: N })
  const read = []
  for (const [i, a] of agents.entries()) { read.push(await a.readAll()); k.note("read-one", { i, count: read[i].length }) }
  k.note("read", { counts: read.map(r => r.length) })
  const started = Date.now()
  const acks = await Promise.all(agents.map((a, i) => a.call("chariox.events.ack", { through: read[i].at(-1).sequence, handled: true }, 900000)))
  const wall = Date.now() - started
  const summary = acks.map((r, i) => ({ agent: agents[i].agent, ok: r.ok, ms: r.ms, acknowledged: r.ok ? r.value.acknowledged?.length : null, skipped: r.ok ? r.value.skipped : null, error: r.ok ? undefined : r.error.slice(0, 300) }))
  save("780-acks.json", { messages_per_agent: N, wall_ms: wall, acks: summary })
  const limit = Number(flags.get("--ack-limit-ms") ?? 10000)
  verdict("780", summary.every(s => s.ok && s.acknowledged === N && s.ms <= limit), { limit_ms: limit, wall_ms: wall, ms: summary.map(s => s.ms), acknowledged: summary.map(s => s.acknowledged) })
}

/** Row 684: the person dismisses a child's card its parent holds; the parent's event acknowledges once. */
async function dismissCell() {
  const { room, main, owner } = await newRoom("dismiss")
  const parent = await fixtureAgent(room, main, "parent")
  const spawned = await parent.must("chariox.room.run_command", { command: `agent spawn kid --provider dev-stub --model ${FIXTURE} --account-profile default --effort low` })
  k.note("spawn", spawned)
  const kidId = spawned.response.agent.id
  const kidRoom = room
  const kid = await fixtureAgent(kidRoom, kidId, "kid", () => parent.must("chariox.room.run_command", { command: `prompt kid "Keep this fixture turn open."` }))
  const blocked = await kid.call("chariox.events.blocked", { reason: "Which snapshot should I delete? (row 684 drill)" })
  k.note("kid-blocked", blocked)
  const decision = await until(async () => (await parent.readAll()).find(e => e.needs_answer || /decision/.test(e.kind)), "parent decision event", 60000)
  const findCard = async () => {
    for (const id of [kidRoom, room]) {
      const found = (await session(id)).active_interactions?.find(c => c.related_agent_id === kidId || JSON.stringify(c).includes(kidId))
      if (found) return { ...found, room: id }
    }
  }
  const card = await until(findCard, "kid card", 30000)
  k.note("card", { id: card.id, choices: card.choices?.map(c => c.id), decision: { sequence: decision.sequence, kind: decision.kind, needs_answer: decision.needs_answer } })
  const dismissed = await k.rpc({ RespondToInteraction: { session_id: card.room, interaction_id: card.id, choice_id: "dismiss" } })
  k.note("dismissed", dismissed)
  const first = await parent.call("chariox.events.ack", { sequence: decision.sequence, handled: true })
  const second = await parent.call("chariox.events.ack", { sequence: decision.sequence, handled: true })
  const after = (await parent.readAll()).find(e => e.sequence === decision.sequence) ?? null
  const tree = (await k.rpc(requests.listDescendantsRequest(room, main))).AgentTree.tree
  const kidNode = JSON.stringify(tree).includes(kidId) ? tree : null
  const cardAfter = (await session(card.room)).active_interactions?.find(c => c.id === card.id) ?? null
  save("684.json", { decision, card, dismissed, first, second, after, tree: kidNode, cardAfter })
  verdict("684", verifyDismissOutcome({ dismissed, first, second, sequence: decision.sequence, after, cardAfter }), { dismissed: dismissed.InteractionResponded?.outcome, first: first.ok ? first.value : first.error, second: second.ok ? second.value : second.error, event_after: after && { state: after.state, needs_answer: after.needs_answer } })
}

const { caughtError } = await runDrillLifecycle({
  start: async () => {
    k = await startDrillKernel({
      label: `rad${cell}`, binary: kernelBinary, stateRoot, evidence,
      extraEnv: { CHARIOX_PROVIDER_DEV_STUB: "1", CHARIOX_ROOM_AGENT_TOOLS: "1" },
    })
    home = k.env.CHARIOX_HOME
    save = (name, value) => writeFileSync(join(evidence, name), JSON.stringify(value, null, 1) + "\n", { mode: 0o600 })
    verdict = (name, pass, data = {}) => { results.push({ cell: name, result: pass ? "PASS" : "FAIL", ...data }); save("results.json", results); k.note(`cell ${name} ${pass ? "PASS" : "FAIL"}`, data) }
    query = sql => JSON.parse(execFileSync("sqlite3", ["-readonly", "-json", join(home, "state.db"), sql]).toString() || "[]")
    session = async room => (await k.rpc({ GetSessionState: { session_id: room } })).SessionState.session
    tasks = async room => (await session(room)).agent_work ?? []
    return k
  },
  setup: async () => {
    writeFileSync(join(home, "config.toml"), `[credential_vault]\nbackend = "chariox_encrypted"\npath = "${home}/vault.json"\nunlock_policy = "kernel_init"\n[workflow]\nsession_default_max_agents = 64\n[state]\npath = "${home}/state.db"\n`, { mode: 0o600 })
    await k.coldRestart()
    const builtFrom = join(dirname(kernelBinary), "HEAD")
    writeFileSync(join(evidence, "driver.mjs"), readFileSync(new URL(import.meta.url)))
    writeFileSync(join(evidence, "provenance.json"), JSON.stringify({ cell, model, kernel_sha256: createHash("sha256").update(readFileSync(kernelBinary)).digest("hex"), built_from: existsSync(builtFrom) ? readFileSync(builtFrom, "utf8").trim() : null }, null, 1) + "\n")
  },
  run: async () => {
    if (cell === "31") await replyCells(["31a", "31b"])
    else if (cell === "515") await replyCells(["515"])
    else if (cell === "780") await ackCell()
    else await dismissCell()
  },
  onError: (kernel, error) => {
    kernel.note("drill-error", { message: String(error?.stack ?? error).slice(0, 2000) })
  },
  closeClients: async () => {
    for (const c of clients) await c.close().catch(() => {})
  },
})
const exitCode = computeExitCode(results, caughtError)
console.log(JSON.stringify(results))
process.exit(exitCode)
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main()
}
