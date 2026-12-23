import { type IncomingMessage } from "node:http"
import { Transform } from "node:stream"
import { StringDecoder } from "node:string_decoder"

import { redactHiddenInstructions } from "./hidden-instructions.js"

export function requestHeadersForFetch(request: IncomingMessage): Headers {
  const headers = new Headers()
  for (const [key, value] of Object.entries(request.headers)) {
    if (!value || key.toLowerCase() === "host" || key.toLowerCase() === "content-length") continue
    if (Array.isArray(value)) {
      for (const entry of value) headers.append(key, entry)
    } else {
      headers.set(key, value)
    }
  }
  return headers
}

/** `before` may name a frame that the client must see ahead of the given one. */
export function createSseHiddenInstructionRedactor(before: (frame: string) => string | null = () => null): Transform {
  let carry = ""
  const decoder = new StringDecoder("utf8")
  return new Transform({
    transform(chunk, _encoding, callback) {
      carry += typeof chunk === "string" ? chunk : decoder.write(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk))
      while (true) {
        const separator = findSseFrameSeparator(carry)
        if (!separator) break
        const frame = carry.slice(0, separator.index)
        const delimiter = carry.slice(separator.index, separator.index + separator.length)
        const inserted = before(frame)
        if (inserted) this.push(`${inserted}\n\n`)
        this.push(redactHiddenInstructions(frame))
        this.push(delimiter)
        carry = carry.slice(separator.index + separator.length)
      }
      callback()
    },
    flush(callback) {
      carry += decoder.end()
      if (carry) this.push(redactHiddenInstructions(carry))
      callback()
    },
  })
}

export function createHiddenInstructionRedactor(): Transform {
  let carry = ""
  const keepTail = 64
  const decoder = new StringDecoder("utf8")
  return new Transform({
    transform(chunk, _encoding, callback) {
      const text = typeof chunk === "string" ? chunk : decoder.write(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk))
      const combined = `${carry}${text}`
      const redacted = redactHiddenInstructions(combined)
      const startIndex = redacted.lastIndexOf("<<<CHARIOX_NATIVE_TUI_HIDDEN_INSTRUCTIONS>>>")
      if (startIndex >= 0) {
        this.push(redacted.slice(0, startIndex))
        carry = redacted.slice(startIndex)
      } else {
        const emitLength = Math.max(0, redacted.length - keepTail)
        this.push(redacted.slice(0, emitLength))
        carry = redacted.slice(emitLength)
      }
      callback()
    },
    flush(callback) {
      carry += decoder.end()
      if (carry) this.push(redactHiddenInstructions(carry))
      callback()
    },
  })
}

function findSseFrameSeparator(value: string): { index: number; length: number } | null {
  const candidates = [
    { index: value.indexOf("\r\n\r\n"), length: 4 },
    { index: value.indexOf("\n\n"), length: 2 },
  ].filter((candidate) => candidate.index >= 0)
  if (candidates.length === 0) return null
  candidates.sort((left, right) => left.index - right.index)
  return candidates[0] ?? null
}
