// Row 778: an agent's copy to another kernel of the owner ends with verified bytes, or at once with
// what to do. Run under a private systemd unit with a clean environment and an approved Codex account:
//   node scripts/drills/files-copy-release.mjs --state-root ~/.chariox/dev/<task>/drill --evidence-dir <dir> \
//     --kernel-binary <kernel> --relay-binary <relay> --codex-profile-path <codex home>
// Each cell checks the agent's one chariox.files.copy call in its turn's history and how it ended.
// The older destination is a stand-in, not a protocol-1014 kernel: an older kernel cannot enroll with
// this drill's loopback Cloud, so the stand-in registers on the real relay with a fresh identity key,
// as protocol 1014 with the gateway's framing flag, and counts the peer requests the relay delivers
// to it. A second registered stand-in sends it one request first, to prove the count sees delivery.
import assert from "node:assert/strict"
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto"
import { createRequire } from "node:module"
import { execFileSync } from "node:child_process"
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { getSessionHistoryOutlineRequest } from "../../packages/kernel-client/dist/ipc-recall-requests.js"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const WebSocket = createRequire(new URL("../../packages/kernel-client/package.json", import.meta.url))("ws")
const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "codex")
const drill = await createDrill(flags, { kernelEnvironment: { CHARIOX_ROOM_AGENT_TOOLS: "1" } })
const { a, b, room, record, save } = drill
const digest = path => createHash("sha256").update(readFileSync(path)).digest("hex")
const sha256hex = text => createHash("sha256").update(text).digest("hex")
const idle = async () => {
  const prompt = (await drill.state()).prompt_states?.[room.agent]
  return !prompt?.active_prompt && !prompt?.queued_prompts?.length
}

// The turn whose prompt carries `marker`, and every chariox.files.copy and shell call in it; null
// until the turn shows.
async function turnCalls(marker) {
  const outline = await a.rpc(getSessionHistoryOutlineRequest(room.id, [room.agent], 50, null, true))
  const agent = outline.SessionHistoryOutline.agents.find(item => item.agent_id === room.agent)
  const turns = agent.turns.filter(turn => turn.user_prompt.entry.text.includes(marker))
  assert(turns.length <= 1, `turns with ${marker}: ${turns.length}`)
  const [turn] = turns
  if (!turn) return null
  const blobs = new Map((agent.prefetched_blobs ?? []).map(blob => [blob.blob_id, blob.entries]))
  const pages = [...turn.entries, ...turn.blobs.flatMap(blob => blobs.get(blob.blob_id) ?? []), ...(turn.summary ? [turn.summary] : [])]
  const entries = pages.map(page => page.entry)
  const calls = new Map()
  for (const entry of entries.filter(entry => entry.kind === "provider_tool")) {
    const update = JSON.parse(entry.text)
    calls.set(update.id, { ...calls.get(update.id), ...update })
  }
  const all = [...calls.values()]
  const replies = entries.filter(entry => entry.kind === "provider_output").map(entry => entry.text)
  return {
    turn: { turn_id: turn.turn_id, lifecycle: turn.lifecycle, outcome: turn.outcome ?? null },
    copies: all.filter(call => /files[._]copy$/.test(call.tool ?? "")),
    shells: all.filter(call => call.tool === "bash"),
    replies,
  }
}

// A kernel that registers on the relay as protocol 1014 with the gateway's framing flag, and keeps
// each peer request the relay delivers to it.
async function olderStandIn(machineId) {
  const cloud = JSON.parse(a.env.CHARIOX_CLOUD_RELAY_CONFIG_JSON)
  const post = async (path, body) => {
    const response = await fetch(`${cloud.api_url}${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })
    assert(response.ok, `${path}: ${response.status}`)
    return response.json()
  }
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" })
  const jwk = publicKey.export({ format: "jwk" })
  const publicKeyBase64 = Buffer.concat([Buffer.from([4]), Buffer.from(jwk.x, "base64url"), Buffer.from(jwk.y, "base64url")]).toString("base64")
  const kernelId = `kernel-${randomBytes(8).toString("hex")}`
  await post("/auth/kernel/migrate", { kernelId, machineId, publicKeyThumbprint: sha256hex(publicKeyBase64) })
  await post("/kernels/presence", { kernelId, machineId, status: "ONLINE", metadata: { relay_public_key: publicKeyBase64 } })
  const { token } = await post("/relay/token", { subject: kernelId, subjectKind: "kernel", publicKeyThumbprint: sha256hex(publicKeyBase64), allowedActions: ["daemon.register", "daemon.heartbeat", "packet.route", "peer.request", "peer.event"] })
  const socket = new WebSocket(cloud.relay_url)
  const challenge = await new Promise((resolve, reject) => {
    let offered
    socket.once("upgrade", response => { offered = response.headers["x-chariox-registration-challenge"] })
    socket.once("open", () => resolve(offered))
    socket.once("error", reject)
  })
  const incoming = [], envelopes = []
  socket.on("message", (data, binary) => {
    // The stand-in offers no binary requests, so every delivery is a JSON envelope.
    if (binary) return envelopes.push("binary")
    const envelope = JSON.parse(String(data))
    envelopes.push(envelope.kind)
    if (envelope.kind === "daemon_incoming_peer_request") {
      incoming.push({ relay_request_id: envelope.relay_request_id, from: envelope.from_daemon_id })
    }
  })
  const registration = {
    auth_token: token, daemon_id: kernelId, machine_id: machineId, kernel_started_at_ms: Date.now(),
    public_key: publicKeyBase64, capabilities: ["kernel_ws", "framed_plaintext_v1"], local_protocol: 1014,
  }
  const message = JSON.stringify(["chariox-relay-registration-v1", new URL(cloud.relay_url).host.toLowerCase(), kernelId, sha256hex(token), challenge])
  const proof = sign("sha256", Buffer.from(message), { key: privateKey, dsaEncoding: "ieee-p1363" }).toString("base64")
  socket.send(JSON.stringify({ kind: "daemon_register", registration, proof }))
  await until(() => envelopes.includes("daemon_registered"), "the older stand-in registers on the relay", 15000)
  // A request to another kernel; its ciphertext is never opened by the relay.
  const request = target => socket.send(JSON.stringify({
    kind: "daemon_peer_request", request_id: `probe-${randomBytes(4).toString("hex")}`, target: { daemon_id: target },
    encrypted_request: { sender_public_key: publicKeyBase64, nonce: randomBytes(12).toString("base64"), ciphertext: randomBytes(32).toString("base64") },
  }))
  return { kernelId, incoming, envelopes, request, close: () => socket.close() }
}

// The tool result the agent got, as the kernel answered it.
function toolPayload(call) {
  try {
    const output = JSON.parse(call?.output ?? "null")
    return output?.structuredContent ?? JSON.parse(output?.content?.[0]?.text ?? "null")
  } catch { return { unparsed: call?.output ?? null } }
}

async function copyTurn(label, source, machine, landing) {
  const marker = `copy-${label}-${Date.now()}`
  const started = Date.now()
  await drill.submit(`${marker}: call the chariox.files.copy tool once with arguments {"source":{"path":"${source}"},"destination":{"machine":"${machine}","folder":"${landing}"},"wait_seconds":300}. Use no other tool. Then reply with ${marker} followed by the tool result's state and error, nothing else.`)
  await until(async () => {
    const shown = await turnCalls(marker)
    return shown && shown.turn.lifecycle !== "open" && await idle()
  }, `${label} copy turn ends`, 420000)
  return { marker, seconds: Math.round((Date.now() - started) / 1000), ...(await turnCalls(marker)) }
}

const standIns = []
const registered = async machine => {
  try { standIns.push(await olderStandIn(machine)) } catch (error) { standIns.forEach(it => it.close()); await drill.cleanup(); throw error }
  return standIns.at(-1)
}
const standIn = await registered("ao-machine-older")
const prober = await registered("ao-machine-probe")
try {
  // The 11-29 pair: a two-file pins folder of 88 bytes, and a folder of many small files.
  const pins = join(a.dir, "work", "pins"), tree = join(a.dir, "work", "tree")
  mkdirSync(pins); mkdirSync(tree)
  writeFileSync(join(pins, "a.pin"), "x".repeat(44)); writeFileSync(join(pins, "b.pin"), "y".repeat(44))
  for (let n = 0; n < 200; n++) writeFileSync(join(tree, `f${n}.bin`), randomBytes(16 * 1024))
  const landing = join(b.dir, "work")
  const savedJobs = () => execFileSync("find", [b.dir, "-path", "*/file-transfers/*.json"]).toString().split("\n").filter(Boolean)
    .map(file => { try { return JSON.parse(readFileSync(file, "utf8")) } catch { return { unreadable: file } } })
  const results = {}
  for (const [label, source] of [["pins", pins], ["tree", tree]]) {
    const cell = await copyTurn(label, source, b.status.daemon_id, landing)
    const [copy] = cell.copies
    const payload = toolPayload(copy)
    results[label] = {
      ...cell,
      result: payload,
      destinationJobs: savedJobs().filter(job => JSON.stringify(job).includes(payload?.job_id ?? "no job")).length,
      copied: existsSync(join(landing, label)) && readdirSync(source).every(name =>
        existsSync(join(landing, label, name)) && digest(join(landing, label, name)) === digest(join(source, name))),
    }
    record(`${label}-copy`, { seconds: cell.seconds, copies: cell.copies.length, shells: cell.shells.length, state: payload?.state, job: payload?.job_id, copied: results[label].copied })
  }

  // The count sees a request the relay delivers: the prober's reaches the stand-in.
  prober.request(standIn.kernelId)
  await until(() => standIn.incoming.some(request => request.from === prober.kernelId), "the stand-in counts a delivered peer request", 15000)
  const fromKernel = () => standIn.incoming.filter(request => request.from === a.status.daemon_id)
  const before = fromKernel().length
  record("stand-in-counts-delivery", { incoming: standIn.incoming, fromKernelBefore: before })
  const older = await copyTurn("older", pins, standIn.kernelId, "/tmp/never-written")
  const [refusal] = older.copies
  const during = fromKernel().slice(before)
  results.older = { ...older, incomingAtStandIn: standIn.incoming, requestsDuringRefusal: during }
  record("older-copy", { seconds: older.seconds, copies: older.copies.length, status: refusal?.status, error: (refusal?.error ?? refusal?.output ?? "").slice(0, 300), requestsDuringRefusal: during.length })
  save("results.json", results)

  for (const label of ["pins", "tree"]) {
    const result = results[label]
    assert.equal(result.copies.length, 1, `${label}: one chariox.files.copy call: ${JSON.stringify(result.copies)}`)
    assert.equal(result.shells.length, 0, `${label}: no shell call`)
    assert.equal(result.copies[0].status, "completed", `${label}: ${JSON.stringify(result.copies[0])}`)
    assert.equal(result.result?.state, "done", `${label}: ${JSON.stringify(result.result)}`)
    assert.match(result.result?.job_id ?? "", /\S/)
    assert.equal(result.destinationJobs, 1, `${label}: the destination kernel saved the job ${result.result?.job_id}`)
    assert(result.copied, `${label} was not copied with its digests`)
    assert(!/stayed unreachable/.test(JSON.stringify(result.copies)), `${label} waited at 0 bytes`)
    assert(result.replies.some(text => text.includes(result.marker) && /done/.test(text)), `${label} reply: ${result.replies}`)
  }
  assert.equal(older.copies.length, 1, `older: one chariox.files.copy call: ${JSON.stringify(older.copies)}`)
  assert.equal(older.shells.length, 0, "older: no shell call")
  assert.match(`${refusal.error ?? ""} ${refusal.output ?? ""}`, /older Chariox release that cannot exchange files with this kernel; update it/)
  assert.deepEqual(during, [], "the older kernel received no request for the refused copy")
  assert(older.seconds < 120, `older: the refusal came at once, not after a wait (${older.seconds}s)`)
  record("files-copy-cells-pass")
} finally {
  standIns.forEach(it => it.close())
  await drill.cleanup()
}
