// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// TEMPORARY (Landing 18): the agents panel's conversation search requests (agents-search.ts holds the hit and its resource). The
// panel asks each Room the person has on a connected machine (`SearchRecall` with that Room: a kernel refuses recall without a Room
// to anyone but its owner), pages each Room's answer by its cursor to the end and keeps every agent's newest line. Only the panel's
// own chunk uses this, so it stays out of the first load.
import { isRecord, text } from "../data/sanitize.js"
import { throwIfAborted } from "../files/concurrency.js"
import type { Navigator } from "../navigator/navigator.js"
import type { KernelId } from "../platform/kernel-link.js"
import { lineChars, type AgentSearchHit } from "./agents-search.js"

/** The Rooms of one machine a search asks at once. A kernel answers at most 32 requests in flight per browser connection and refuses
 *  the rest (target_backpressure), the page's health question and Inbox watch included; a search leaves that queue to them (row 1214). */
export const searchRoomsAtOnce = 4

/** The most events the kernel answers in one recall page. */
const pageSize = 500
/** The events that are the conversation: what the person (or another agent) asked, and what the agent answered. */
const conversationKinds = new Set(["user_prompt", "prompt_input", "provider_output"])

const parsed = (value: string): unknown => { try { return JSON.parse(value) } catch { return null } }
/** What a routed answer names its next steps by. */
const routes = new Set(["edge_id", "to_node_id"])
/** The texts and numbers of a message. A message with fields reaches the next step as JSON in a text. */
const wordsIn = (value: unknown): readonly string[] => {
  if (typeof value === "string") {
    const fields = /^\s*[[{]/.test(value) ? parsed(value) : null
    return fields !== null && typeof fields === "object" ? wordsIn(fields) : [value]
  }
  if (typeof value === "number") return [String(value)]
  if (Array.isArray(value)) return value.flatMap(wordsIn)
  return isRecord(value) ? Object.entries(value).flatMap(([name, each]) => routes.has(name) ? [] : wordsIn(each)) : []
}
/** What an agent answered at the end of a workflow step: its summary and the message it hands on, or one for each next step. Other data with a summary is not an answer, to the kernel neither. */
const stepAnswer = (value: unknown): readonly string[] | null => {
  if (!isRecord(value)) return null
  const routed = Array.isArray(value.workflow_handoffs) && value.workflow_handoffs.length > 0 ? value.workflow_handoffs : null, summary = typeof value.summary === "string" ? [value.summary] : []
  const output = value.output, message = isRecord(output) && "message" in output ? output.message : output
  if (!routed && (summary.length === 0 || message === undefined || message === output && output !== null && typeof output !== "string")) return null
  return [...summary, ...wordsIn(routed ?? message)]
}

/** Where the JSON object or list that starts at `from` ends, or -1. */
function dataEnd(content: string, from: number): number {
  let depth = 0, quoted = false
  for (let at = from; at < content.length; at++) {
    const sign = content[at]
    if (quoted) { if (sign === "\\") at++; else if (sign === '"') quoted = false }
    else if (sign === '"') quoted = true
    else if (sign === "{" || sign === "[") depth++
    else if ((sign === "}" || sign === "]") && --depth <= 0) return depth === 0 ? at + 1 : -1
  }
  return -1
}

const fence = "```json"
/** A message with each fenced answer of a step as its words. As in the kernel, the data ends where its brackets close: a fence can stand in a word of it, and the closing one can be missing. */
function answersAsWords(content: string): string {
  let words = "", from = 0
  for (let at = content.indexOf(fence); at >= 0; at = content.indexOf(fence, Math.max(at + fence.length, from))) {
    const end = dataEnd(content, at + fence.length), answer = end < 0 ? null : stepAnswer(parsed(content.slice(at + fence.length, end)))
    if (!answer) continue
    words += content.slice(from, at) + answer.join("\n")
    const closing = /\s*```/y
    closing.lastIndex = end
    from = closing.test(content) ? closing.lastIndex : end
  }
  return words + content.slice(from)
}

/**
 * The words of a message as a person or an agent wrote them. A step of a workflow is asked and answered in the kernel's own data format
 * (the hand-over of the step before, and an answer as JSON); its ids, field names and escapes are nobody's words.
 */
function writtenWords(content: string): string {
  const bare = answersAsWords(content.replace(/<\/?(?:endpoint-prompt|workflow-handoff-payloads)>/g, "")).trim()
  if (bare[0] !== "[" && bare[0] !== "{") return bare
  const data = parsed(bare), answer = stepAnswer(data)
  if (answer) return answer.join("\n")
  if (!Array.isArray(data) || data.length === 0 || !data.every(each => isRecord(each) && typeof each.handoff_payload === "string")) return bare
  return data.flatMap((each: { readonly handoff_payload: string }) => {
    const payload = parsed(each.handoff_payload)
    if (!isRecord(payload)) return [each.handoff_payload]
    return [...typeof payload.invocation_prompt === "string" ? [payload.invocation_prompt] : [], ...stepAnswer(payload.completion) ?? wordsIn(payload.completion)]
  }).join("\n")
}

/** The match's line: the message's line that holds the text, trimmed to a readable length around it. */
export function matchLine(content: string, query: string): string | null {
  const needle = query.trim().toLowerCase()
  const line = content.split("\n").find(each => each.toLowerCase().includes(needle))?.trim()
  if (!line) return null
  if (line.length <= lineChars) return line
  const at = line.toLowerCase().indexOf(needle)
  const start = Math.max(0, at - 60)
  return line.slice(start, start + lineChars)
}

export function searchConversationsRequest(query: string, room: string, afterSequence: number | null = null) {
  return {
    SearchRecall: {
      query: query.trim(), session_id: room, agent_id: null, provider: null, model: null, workflow_id: null, machine_id: null,
      repo_root: null, worktree_path: null, kind: null, after_sequence: afterSequence, limit: pageSize,
    },
  }
}

const newestFirst = (left: AgentSearchHit, right: AgentSearchHit) => right.timestamp_ms - left.timestamp_ms

/** The conversation lines of one recall page for the search text, newest first; events that are not conversation are left out. */
export function conversationHits(reply: unknown, query: string): readonly AgentSearchHit[] {
  const events = isRecord(reply) && isRecord(reply.RecallEvents) && Array.isArray(reply.RecallEvents.events) ? reply.RecallEvents.events : null
  if (events === null) throw new Error(isRecord(reply) && isRecord(reply.Error) && typeof reply.Error.message === "string" ? reply.Error.message : "The machine did not answer the search.")
  return events.flatMap((event): AgentSearchHit[] => {
    if (!isRecord(event) || !conversationKinds.has(String(event.kind))) return []
    const room = text(event.session_id), agent = text(event.agent_id), content = text(event.content)
    if (!room || !agent || !content || typeof event.sequence !== "number" || typeof event.timestamp_ms !== "number") return []
    const line = matchLine(writtenWords(content), query)
    return line ? [{ room_id: room, agent_id: agent, sequence: event.sequence, timestamp_ms: event.timestamp_ms, line }] : []
  }).sort(newestFirst)
}

/** One Room's newest line per agent. The kernel answers a search oldest first and names the next page's cursor while a page is
 *  full, so the Room is read page by page to its end: only the whole Room knows each agent's newest line. An aborted search asks
 *  for no further page. */
async function searchRoom(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId, room: string, query: string, signal?: AbortSignal): Promise<readonly AgentSearchHit[]> {
  const newest = new Map<string, AgentSearchHit>()
  let after: number | null = null
  for (;;) {
    throwIfAborted(signal)
    const reply = await navigator.requestKernel(kernelId, searchConversationsRequest(query, room, after))
    for (const hit of conversationHits(reply, query)) {
      const known = newest.get(hit.agent_id)
      if (!known || hit.sequence > known.sequence) newest.set(hit.agent_id, hit)
    }
    const next = isRecord(reply.RecallEvents) && typeof reply.RecallEvents.next_sequence === "number" ? reply.RecallEvents.next_sequence : null
    // The cursor only moves forward; one that does not is the end, not a page to ask again.
    if (next === null || (after !== null && next <= after)) return [...newest.values()]
    after = next
  }
}

export interface ConversationSearch {
  /** Called as each Room answers, with that Room's lines (none when it holds none): no Room waits for another, and a Room's
   *  earlier lines can be replaced by its own answer only. */
  readonly onRoom?: (room: string, hits: readonly AgentSearchHit[]) => void
  /** A Room that failed, when another Room answered. */
  readonly onRoomFailure?: (error: unknown) => void
  /** A replaced search: no Room asks for a further page, nothing more is passed on, and the search rejects with the abort. */
  readonly signal?: AbortSignal
}

/** Asks one machine, a few Rooms at a time, for each agent's newest conversation line that holds the text, newest first; the answer is the
 *  machine's whole answer. A Room that fails is passed to `onRoomFailure` and the others still answer; the search fails only when
 *  every Room it asked failed. */
export async function searchConversations(
  navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId, query: string, rooms: readonly string[], search: ConversationSearch = {},
): Promise<readonly AgentSearchHit[]> {
  const { onRoom, onRoomFailure = () => {}, signal } = search
  const found: AgentSearchHit[] = []
  const failures: unknown[] = []
  let next = 0
  const askRooms = async () => {
    while (next < rooms.length && !signal?.aborted) {
      const room = rooms[next++]!
      await searchRoom(navigator, kernelId, room, query, signal).then(hits => {
        if (signal?.aborted) return
        found.push(...hits)
        onRoom?.(room, hits)
      }, (error: unknown) => { failures.push(error) })
    }
  }
  await Promise.all(Array.from({ length: Math.min(searchRoomsAtOnce, rooms.length) }, askRooms))
  found.sort(newestFirst)
  throwIfAborted(signal)
  if (rooms.length > 0 && failures.length === rooms.length) throw failures[0]
  failures.forEach(onRoomFailure)
  return found
}
