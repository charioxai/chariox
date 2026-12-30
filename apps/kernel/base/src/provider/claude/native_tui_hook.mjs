#!/usr/bin/env node
import { appendFileSync, existsSync, readFileSync, unlinkSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { createHash } from "node:crypto"
import { createConnection, createServer } from "node:net"
import { setTimeout as setCallbackTimeout } from "node:timers"
import { setTimeout as sleep } from "node:timers/promises"

// MP-08 / MP-10 / MP-11: the kernel must settle a prompt rejected by its hook.
let contextFailureEvent = null
function reportContextFailure() {
  if (!contextFailureEvent) return
  try { appendFileSync(process.env.CHARIOX_CLAUDE_NATIVE_EVENTS, JSON.stringify(contextFailureEvent) + "\n") } catch {}
}
const hookWatchdog = setCallbackTimeout(() => {
  try {
    appendFileSync(`${process.env.CHARIOX_CLAUDE_NATIVE_EVENTS}.watchdog`, JSON.stringify({
      at: new Date().toISOString(),
      reason: "hook_event_not_resolved"
    }) + "\n")
  } catch {}
  reportContextFailure()
  process.exit(process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK !== undefined ? 2 : 0)
}, 7000)

async function readHookInput() {
  const chunks = []
  let settled = false
  return await new Promise((resolve) => {
    const finish = () => {
      if (settled) return
      settled = true
      resolve(Buffer.concat(chunks).toString("utf8"))
    }
    process.stdin.on("data", (chunk) => chunks.push(chunk))
    process.stdin.once("end", finish)
    process.stdin.once("error", finish)
    process.stdin.resume()
    setCallbackTimeout(finish, 1000)
  })
}

let nativePromptId = null
try { nativePromptId = readFileSync(`${process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT}.approval-origin`, "utf8").trim() || null } catch {}
const raw = await readHookInput()
let input = {}
try {
  input = raw.trim() ? JSON.parse(raw) : {}
} catch (error) {
  input = { hook_event_name: "parse_error", raw, error: String(error) }
}
const eventName = input.hook_event_name ?? "unknown"
// A provider terminal reports the permission mode the person runs Claude in
// (docs/PROTOCOL.md section 3.3.2.1); every hook input carries it.
if (process.env.CHARIOX_CLAUDE_TERMINAL_MODE_FILE && typeof input.permission_mode === "string") {
  try { writeFileSync(process.env.CHARIOX_CLAUDE_TERMINAL_MODE_FILE, input.permission_mode) } catch {}
}
const dispatchedContext = process.env.CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE === "dispatched"
const promptText = typeof input.prompt === "string" ? input.prompt.trimStart() : ""
const explicitTaskNotificationOrigin =
  input.origin?.kind === "task-notification" ||
  input.turn_origin === "task_notification" ||
  input.turnOrigin === "task_notification" ||
  input.turn_origin === "task-notification" ||
  input.turnOrigin === "task-notification"
const explicitPersonOrigin =
  input.origin?.kind === "human" ||
  input.turn_origin === "human" ||
  input.turnOrigin === "human" ||
  input.turn_origin === "sdk" ||
  input.turnOrigin === "sdk" ||
  input.prompt_source === "typed" ||
  input.promptSource === "typed" ||
  input.prompt_source === "sdk" ||
  input.promptSource === "sdk"
const notificationContext = dispatchedContext && eventName === "UserPromptSubmit" && (
  explicitTaskNotificationOrigin ||
  (!explicitPersonOrigin && (
    promptText.startsWith("<task-notification>") ||
    (promptText.startsWith("[SYSTEM NOTIFICATION - NOT USER INPUT]") && promptText.includes("<task-notification>"))
  ))
)
const parsedContextChunkIndex = Number.parseInt(process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK ?? "", 10)
const contextChunkIndex = Number.isInteger(parsedContextChunkIndex) && parsedContextChunkIndex >= 0
  ? parsedContextChunkIndex
  : null
const contextOnlyHook = contextChunkIndex !== null && contextChunkIndex > 0
if (!contextOnlyHook && eventName === "SessionStart") {
  const sessionId = typeof input.session_id === "string" ? input.session_id.trim() : ""
  if (sessionId && process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT) {
    writeFileSync(`${process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT}.session-start-id`, sessionId)
  }
  try { unlinkSync(join(dirname(process.argv[1]), "mcp-config.json")) } catch {}
}
const hookContextRequestId = eventName === "UserPromptSubmit" || eventName === "PreToolUse" || eventName === "PermissionRequest"
  ? `${Date.now()}-${process.pid}-${Math.random().toString(36).slice(2)}`
  : null
const hookContextDeadlineMs = Date.now() + 5000
if (!contextOnlyHook && eventName === "UserPromptSubmit") {
  contextFailureEvent = {
    hook_event_name: "CharioxContextFailed",
    hook_context_request_id: hookContextRequestId,
    session_id: input.session_id ?? null,
  }
}
if (!contextOnlyHook) {
  appendFileSync(process.env.CHARIOX_CLAUDE_NATIVE_EVENTS, JSON.stringify({
    at: new Date().toISOString(),
    hook_event_name: eventName,
    session_id: input.session_id ?? null,
    hook_context_request_id: hookContextRequestId,
    ...(eventName === "UserPromptSubmit" ? { hook_context_deadline_ms: hookContextDeadlineMs } : {}),
    ...(notificationContext ? { notification_context: true } : {}),
    ...(input.origin !== undefined ? { origin: input.origin } : {}),
    ...(input.prompt_source !== undefined ? { prompt_source: input.prompt_source } : {}),
    ...(input.promptSource !== undefined ? { promptSource: input.promptSource } : {}),
    ...(input.turn_origin !== undefined ? { turn_origin: input.turn_origin } : {}),
    ...(input.turnOrigin !== undefined ? { turnOrigin: input.turnOrigin } : {}),
    native_prompt_id: nativePromptId,
    ...(["PreCompact", "PostCompact", "StopFailure"].includes(eventName) ? { prompt_id: input.prompt_id ?? null } : {}),
    ...(eventName === "PostCompact" ? { compact_summary: input.compact_summary ?? null } : {}),
    prompt: input.prompt ?? null,
    transcript_path: input.transcript_path ?? null,
    permission_mode: input.permission_mode ?? null,
    tool_name: input.tool_name ?? null,
    tool_input: input.tool_input ?? null,
    tool_response: input.tool_response ?? null,
    error: input.error ?? null,
    error_details: eventName === "StopFailure" ? input.error_details ?? null : null,
    last_assistant_message: eventName === "StopFailure" ? input.last_assistant_message ?? null : null,
  }) + "\n")
}

function utf8ContextChunks(value, maximumBytes = 6000) {
  const chunks = []
  let chunk = ""
  let chunkBytes = 0
  for (const scalar of value) {
    const scalarBytes = Buffer.byteLength(scalar, "utf8")
    if (chunk && chunkBytes + scalarBytes > maximumBytes) {
      chunks.push(chunk)
      chunk = ""
      chunkBytes = 0
    }
    chunk += scalar
    chunkBytes += scalarBytes
  }
  if (chunk) chunks.push(chunk)
  return chunks
}

// Claude appends each hook's additionalContext in the order the hooks finish.
// Peer hooks finish first, released in index order, and the primary (index 0)
// finishes last: peer i carries chunk i - 1 and the primary the final chunk.
function hookContextChunk(context, hookIndex) {
  const chunks = utf8ContextChunks(context)
  if (hookIndex === 0) return chunks.at(-1) ?? ""
  return hookIndex < chunks.length ? chunks[hookIndex - 1] : ""
}

async function processGone(pid, deadline) {
  if (!Number.isInteger(pid) || pid <= 1) return
  while (Date.now() < deadline) {
    try { process.kill(pid, 0) } catch (error) { if (error.code === "ESRCH") return }
    await sleep(5)
  }
}

async function freshContext() {
  // Structured print turns already carry the kernel-dispatched envelope.
  // The primary hook freezes it once for this invocation's chunk delivery.
  if (dispatchedContext && !notificationContext) {
    return readFileSync(process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT, "utf8")
  }
  const responseDir = process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES
  if (!hookContextRequestId || !responseDir) throw new Error("missing context response route")
  const responseFile = join(responseDir, `${hookContextRequestId}.txt`)
  const failureFile = join(responseDir, `${hookContextRequestId}.error`)
  const deadline = hookContextDeadlineMs
  while (Date.now() < deadline) {
    if (existsSync(failureFile)) {
      const failure = JSON.parse(readFileSync(failureFile, "utf8"))
      unlinkSync(failureFile)
      const error = new Error(failure.message)
      error.retryNative = failure.retry_native === true
      throw error
    }
    if (existsSync(responseFile)) {
      const context = readFileSync(responseFile, "utf8")
      unlinkSync(responseFile)
      if (dispatchedContext) rememberTurnIds(context)
      return context
    }
    await sleep(25)
  }
  throw new Error("context response timed out")
}

// Row 1274: the kernel answered this turn's context itself (an adopted notification turn), so
// the kernel's submit never wrote its ids. The compaction hook must name this turn's ids, never
// the previous turn's: keep exactly the blocks this answer carries, or none. The agent's own
// instructions come back the same way (row 1710).
function rememberTurnIds(context) {
  const blocks = ["chariox-work-context", "chariox-agent-message-origin", "chariox-agent-instructions"].map(tag => {
    const open = `<${tag}>`
    const close = `</${tag}>`
    const start = context.indexOf(open)
    const end = start < 0 ? -1 : context.indexOf(close, start)
    return end < 0 ? null : context.slice(start, end + close.length)
  }).filter(Boolean)
  writeFileSync(`${process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT}.turn-ids`, blocks.join("\n"))
}

// Claude runs the eight chunk hooks in parallel and waits for all of them.
// Share this invocation's immutable response over a private local socket;
// a file containing the preceding turn's context is never a response.
let contextChunkDeliverySocket

async function currentContextChunk() {
  if (contextChunkIndex === null) return utf8ContextChunks(await freshContext())[0] ?? ""
  const contextDirectory = dirname(process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT)
  const invocation = createHash("sha256").update(raw).digest("hex").slice(0, 24)
  process.chdir(contextDirectory)
  const socketPath = `./.prompt-context-${invocation}.sock`
  const deadline = Date.now() + 6000
  if (contextOnlyHook) {
    while (Date.now() < deadline) {
      try {
        return await new Promise((resolve, reject) => {
          const socket = createConnection(socketPath)
          let response = ""
          socket.setTimeout(Math.max(1, deadline - Date.now()), () => socket.destroy(new Error("context chunk timed out")))
          socket.on("error", reject)
          socket.on("connect", () => socket.write(JSON.stringify({ index: contextChunkIndex, pid: process.pid }) + "\n"))
          socket.on("data", data => {
            response += data
            if (response.length > 12_000) { socket.destroy(new Error("invalid context chunk")); return }
            if (!response.endsWith("\n")) return
            try {
              const packet = JSON.parse(response)
              if (!packet.accepted) {
                const error = new Error(packet.message || "context was not accepted")
                error.contextRejected = true
                error.retryNative = packet.retryNative === true
                socket.end("delivered\n", () => reject(error))
                return
              }
              if (typeof packet.context !== "string") throw new Error("invalid context response")
              contextChunkDeliverySocket = socket
              socket.removeAllListeners("data")
              resolve(packet.context)
            } catch (error) { socket.destroy(); reject(error) }
          })
          socket.on("end", () => reject(new Error("context chunk closed before delivery")))
        })
      } catch (error) {
        if (error.contextRejected) throw error
        await sleep(25)
      }
    }
    throw new Error("current context chunk unavailable")
  }
  // A previous crashed hook can leave its socket inode, but a live one must
  // never be removed or replaced by another prompt invocation.
  if (existsSync(socketPath)) {
    const stale = await new Promise(resolve => {
      const probe = createConnection(socketPath)
      probe.on("connect", () => { probe.destroy(); resolve(false) })
      probe.on("error", error => resolve(error.code === "ECONNREFUSED"))
    })
    if (!stale) throw new Error("context invocation already active")
    unlinkSync(socketPath)
  }
  let context
  let contextError
  let delivered = 0
  const deliveredIndexes = new Set()
  const peers = new Set()
  // Peers holding a non-empty chunk wait for their release, in index order.
  const held = new Map()
  const server = createServer(socket => {
    peers.add(socket)
    socket.on("close", () => peers.delete(socket))
    socket.on("error", () => {})
    socket.setTimeout(Math.max(1, deadline - Date.now()), () => socket.destroy())
    let request = ""
    socket.on("data", async data => {
      request += data
      if (request.length > 128) { socket.destroy(); return }
      if (!request.endsWith("\n")) return
      socket.removeAllListeners("data")
      let index
      let pid
      try { ({ index, pid } = JSON.parse(request)) } catch { socket.destroy(); return }
      if (!Number.isInteger(index) || index < 1 || index > 7 || deliveredIndexes.has(index)
        || !Number.isInteger(pid) || pid <= 1) { socket.destroy(); return }
      deliveredIndexes.add(index)
      while (context === undefined && !contextError && Date.now() < deadline) await sleep(10)
      const chunk = hookContextChunk(context ?? "", index)
      let acknowledgement = ""
      socket.on("data", data => {
        acknowledgement += data
        if (acknowledgement === "delivered\n") {
          delivered += 1
          if (chunk) held.set(index, { socket, pid })
          else socket.end()
        } else if (acknowledgement.length > 16) socket.destroy()
      })
      socket.write(JSON.stringify({ accepted: context !== undefined && !contextError, context: chunk,
        message: contextError?.message, retryNative: contextError?.retryNative === true }) + "\n")
    })
  })
  try {
    await new Promise((resolve, reject) => { server.once("error", reject); server.listen(socketPath, resolve) })
    try { context = await freshContext() } catch (error) { contextError = error }
    while (delivered < 7 && Date.now() < deadline) await sleep(10)
    if (contextError) throw contextError
    if (context === undefined || delivered !== 7) throw new Error("current context was not delivered to every hook")
    for (const index of [...held.keys()].sort((left, right) => left - right)) {
      const peer = held.get(index)
      peer.socket.end()
      await processGone(peer.pid, deadline)
      await sleep(20)
    }
    return hookContextChunk(context, 0)
  } finally {
    for (const peer of peers) peer.destroy()
    await new Promise(resolve => server.close(resolve))
    try { unlinkSync(socketPath) } catch {}
  }
}

if (eventName === "UserPromptSubmit") {
  try {
    const additionalContext = await currentContextChunk()
    await new Promise((resolve, reject) => process.stdout.write(
      JSON.stringify({ hookSpecificOutput: { hookEventName: "UserPromptSubmit", additionalContext } }),
      error => error ? reject(error) : resolve(),
    ))
    if (contextChunkDeliverySocket) {
      const socket = contextChunkDeliverySocket
      const released = new Promise(resolve => { socket.once("end", resolve); socket.once("close", resolve) })
      await new Promise((resolve, reject) => socket.write("delivered\n", error => error ? reject(error) : resolve()))
      await released
    }
    if (!contextOnlyHook && process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS === "1") {
      appendFileSync(process.env.CHARIOX_CLAUDE_NATIVE_EVENTS, JSON.stringify({
        at_ms: Date.now(),
        hook_event_name: "CharioxContextDelivered",
        hook_context_request_id: hookContextRequestId,
        session_id: input.session_id ?? null,
      }) + "\n")
    }
    process.exit(0)
  } catch (error) {
    if (contextOnlyHook && error.contextRejected && error.retryNative) process.exit(0)
    if (error.retryNative && contextFailureEvent) {
      await new Promise((resolve, reject) => process.stdout.write(JSON.stringify({
        decision: "block", reason: "Running the selected native skill.",
        hookSpecificOutput: { hookEventName: "UserPromptSubmit", suppressOriginalPrompt: true },
      }), error => error ? reject(error) : resolve()))
      contextFailureEvent.hook_event_name = "CharioxNativeSkillRedirected"
      reportContextFailure()
      process.exit(0)
    }
    reportContextFailure()
    process.stderr.write((error.message || "Chariox could not prepare current prompt context. Retry after the kernel is ready.") + "\n")
    process.exit(2)
  }
} else if (eventName === "SessionStart" && input.source === "compact" && dispatchedContext && !contextOnlyHook) {
  // Row 1274: a compaction during a turn can drop the prompt hook's context that named the
  // running turn's work_id and origin_prompt_id. Claude adds this after the compacted summary.
  let ids = ""
  try { ids = readFileSync(`${process.env.CHARIOX_CLAUDE_NATIVE_CONTEXT}.turn-ids`, "utf8").trim() } catch {}
  if (ids) {
    await new Promise(resolve => process.stdout.write(JSON.stringify({
      hookSpecificOutput: {
        hookEventName: "SessionStart",
        additionalContext: `Your conversation was compacted. This turn's ids are unchanged:\n${ids}`,
      },
    }), () => resolve()))
  }
} else if (eventName === "PreToolUse" || eventName === "PermissionRequest") {
  // A question always needs a person, in every permission mode: allowing it
  // unanswered would leave Claude's own question menu waiting on no one.
  if (input.permission_mode === "bypassPermissions" && input.tool_name !== "AskUserQuestion") {
    if (eventName === "PermissionRequest") {
      // PermissionRequestHookSpecificOutput nests the PermissionResult under
      // `decision`. PreToolUse uses a separate event-specific output shape.
      process.stdout.write(JSON.stringify({
        hookSpecificOutput: {
          hookEventName: "PermissionRequest",
          decision: {
            behavior: "allow"
          }
        }
      }))
    }
    process.exit(0)
  }
  // The kernel bridges only events that name a tool; waiting on any other
  // event would hold Claude for the full decision deadline.
  if (typeof input.tool_name !== "string" || !input.tool_name.trim()) {
    process.exit(0)
  }
  clearTimeout(hookWatchdog)
  const responseDir = process.env.CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES
  const responseFile = responseDir && hookContextRequestId
    ? join(responseDir, `${hookContextRequestId}.json`)
    : null
  if (responseFile) {
    // CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS
    // A question has no deadline: nobody may see the agent that asked, so only
    // the answer or Claude's own hook timeout ends the wait.
    const deadline = input.tool_name === "AskUserQuestion" ? Infinity : Date.now() + 83160000
    while (Date.now() < deadline) {
      if (existsSync(responseFile)) {
        try {
          const decision = JSON.parse(readFileSync(responseFile, "utf8"))
          try { unlinkSync(responseFile) } catch {}
          if (decision?.behavior) {
            process.stdout.write(JSON.stringify({
              hookSpecificOutput: {
                hookEventName: eventName,
                decision: {
                  behavior: decision.behavior,
                  ...(decision.behavior === "deny" ? { message: decision.message ?? "Denied through Chariox." } : {}),
                  // A stopped turn ends here: without it Claude reads the denial as
                  // feedback and asks for the same tool again.
                  ...(decision.behavior === "deny" && decision.interrupt === true ? { interrupt: true } : {}),
                  ...(decision.behavior === "allow" && decision.updatedInput ? { updatedInput: decision.updatedInput } : {})
                }
              }
            }))
          }
        } catch {}
        break
      }
      await sleep(50)
    }
  }
}
process.exit(0)
