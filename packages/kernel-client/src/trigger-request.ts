// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * An agent's trigger hands outside input to the agent inside a frame, so the agent reads it as data and not as an instruction.
 * People read the request itself. Only a prompt the kernel wrote may be read this way: anybody can type the same words.
 */
export type TriggerRequest = {
  /** What the owner told the agent to do with every request. */
  readonly instruction: string
  readonly kind: string
  /** The request as normal text. */
  readonly request: string
}

// The kernel writes the input as one line of JSON without angle brackets, so the last frame is always its own.
const frame = /^([\s\S]*?)<chariox-trigger-input kind="([a-z_]+)">\n([^\n]*)\n<\/chariox-trigger-input>\s*$/

export function triggerRequest(prompt: string): TriggerRequest | null {
  const match = frame.exec(prompt)
  if (!match) return null
  try {
    const payload = JSON.parse(match[3]!) as unknown
    return { instruction: match[1]!.trim(), kind: match[2]!, request: requestText(isObject(payload) && "input" in payload ? payload.input : payload) }
  } catch { return null }
}

/** The request a trigger's prompt carries, for a place that shows and edits only the request; null for any other prompt. */
export function triggerRequestText(prompt: string): string | null {
  const framed = triggerRequest(prompt)
  return framed && (framed.request.trim() || "Empty request")
}

/**
 * The same prompt with an edited request. The frame stays, whatever the text says: the agent must go on reading it as data.
 * An unchanged request keeps every byte; an edited one drops the raw copy of the body, which would contradict it.
 */
export function withTriggerRequest(prompt: string, request: string): string {
  const match = frame.exec(prompt), before = triggerRequestText(prompt)
  if (!match || before === null) return request
  if (request.trim() === before) return prompt
  const line = JSON.stringify({ input: { prompt: request } }).replaceAll("<", "\\u003c").replaceAll(">", "\\u003e")
  return `${match[1]}<chariox-trigger-input kind="${match[2]}">\n${line}\n</chariox-trigger-input>`
}

const isObject = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const isEmpty = (value: unknown) => value === null || value === undefined || value === "" || (typeof value === "object" && Object.keys(value).length === 0)

/** A request as the person who sent it reads it: its text and its fields. */
export function requestText(input: unknown): string {
  if (typeof input === "string") return input
  if (!isObject(input)) return input === null || input === undefined ? "" : JSON.stringify(input, null, 2)
  // A webhook arrives with its headers; the request is its body, or its query when it has none.
  if (isObject(input.headers) && "body" in input && "query" in input) return requestText(isEmpty(input.body) ? input.query : input.body)
  const { prompt, ...rest } = input
  const message = typeof prompt === "string" ? prompt : undefined
  const fields = Object.entries(message === undefined ? input : rest).map(([name, value]) => `${name}: ${typeof value === "string" ? value : JSON.stringify(value)}`).join("\n")
  return [message, fields].filter(Boolean).join("\n\n")
}
