// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
const utf8Decoder = new TextDecoder("utf-8", { fatal: true })
const roomTerminalOutputFields: readonly (readonly [string, "base64" | "text"])[] = [["data_base64", "base64"]]
const roomTerminalSnapshotFields: readonly (readonly [string, "base64" | "text"])[] = [
  ["screen_ansi_base64", "base64"],
  ["screen_text", "text"],
  ["scrollback_text", "text"],
]

function hasSingleOwnKey(obj: Record<string, unknown>, expectedKey: string): boolean {
  let seen = false
  for (const key in obj) {
    if (!Object.hasOwn(obj, key)) continue
    if (seen || key !== expectedKey) return false
    seen = true
  }
  return seen
}

/** CXT1: u32 JSON header length, record metadata with byte ranges, raw terminal bytes. */
/**
 * `rawPacket`: a reader of the decoded object (not of a JSON text made from it) takes a mirror packet's deflated body as
 * bytes in `packet`; every other reader gets `packet_base64` as before.
 */
export function decodeTerminalOutput(bytes: Uint8Array, rawPacket = false): Record<string, unknown> | null {
  if (bytes.length < 4 || bytes[0] !== 0x43 || bytes[1] !== 0x58 || bytes[2] !== 0x54 || bytes[3] !== 0x31) return null
  const invalid = () => new Error("invalid terminal output event")
  if (bytes.length < 8) throw invalid()
  const size = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(4)
  if (size < 2 || size > 1024 * 1024 || size > bytes.length - 8) throw invalid()
  const event: unknown = JSON.parse(utf8Decoder.decode(bytes.subarray(8, 8 + size)))
  if (!event || typeof event !== "object" || Array.isArray(event)) throw invalid()
  const output = event as Record<string, unknown>
  const payload = bytes.subarray(8 + size)
  if (hasSingleOwnKey(output, "RoomTerminal") && output.RoomTerminal) {
    const room = output.RoomTerminal as { result?: { result?: string; output?: Record<string, unknown>; snapshot?: Record<string, unknown> } }
    const result = room.result
    const body = result?.result === "output" ? result.output : result?.result === "snapshot" ? result.snapshot : null
    if (!body || typeof body !== "object" || Array.isArray(body)) throw invalid()
    const fields = result!.result === "output" ? roomTerminalOutputFields : roomTerminalSnapshotFields
    let cursor = 0
    for (const [key, encoding] of fields) {
      const range = body[key]
      if (!Array.isArray(range) || range.length !== 2) throw invalid()
      const [offset, length] = range
      if (offset !== cursor || !Number.isSafeInteger(length) || length < 0 || length > payload.length - cursor) throw invalid()
      const data = payload.subarray(cursor, cursor + length)
      if (encoding === "text") body[key] = utf8Decoder.decode(data)
      else {
        body[key] = base64Of(data)
      }
      cursor += length
    }
    if (cursor !== payload.length) throw invalid()
    return output
  }
  // A Browser reply keeps its bytes raw, in this order: a mirror packet's deflated body (handed on as bytes, `packet`),
  // each whole resource, then a picture's pixels.
  if (hasSingleOwnKey(output, "KernelBrowser") && output.KernelBrowser) {
    const result = (output.KernelBrowser as { result?: Record<string, unknown> }).result
    if (!result || typeof result !== "object" || Array.isArray(result)) throw invalid()
    const holders: [Record<string, unknown>, string][] = []
    const collectPacket = (packet: Record<string, unknown>) => {
      holders.push([packet, "packet_base64"])
      if (Array.isArray(packet.resources)) for (const resource of packet.resources) if (resource && typeof resource === "object") holders.push([resource as Record<string, unknown>, "data_base64"])
    }
    collectPacket(result)
    if (result.initial_packet && typeof result.initial_packet === "object" && !Array.isArray(result.initial_packet)) {
      collectPacket(result.initial_packet as Record<string, unknown>)
    }
    holders.push([result, "data_base64"])
    let cursor = 0
    for (const [holder, key] of holders) {
      const range = holder[key]
      if (!Array.isArray(range)) continue
      const [offset, length] = range
      if (range.length !== 2 || offset !== cursor || !Number.isSafeInteger(length) || length < 0 || length > payload.length - cursor) throw invalid()
      const data = payload.subarray(cursor, cursor + length)
      if (rawPacket && key === "packet_base64") {
        delete holder[key]
        holder.packet = new Uint8Array(data)
      } else holder[key] = base64Of(data)
      cursor += length
    }
    if (cursor !== payload.length) throw invalid()
    return output
  }
  // A Room terminal stream page keeps its bytes raw: its one reader draws them as they are.
  if (output.event === "room_terminal_output") {
    const range = output.bytes
    if (!Array.isArray(range) || range.length !== 2 || range[0] !== 0 || range[1] !== payload.length) throw invalid()
    output.bytes = payload
    return output
  }
  const records: unknown = output.event === "terminal_output" ? output.records
    : hasSingleOwnKey(output, "TerminalOutput")
      && typeof output.TerminalOutput === "object" && output.TerminalOutput !== null && !Array.isArray(output.TerminalOutput)
      ? (output.TerminalOutput as Record<string, unknown>).records : null
  if (!Array.isArray(records)) throw invalid()
  let cursor = 0
  for (const record of records) {
    if (!record || typeof record !== "object" || Array.isArray(record)) throw invalid()
    const range: unknown = record.bytes
    if (!Array.isArray(range) || range.length !== 2) throw invalid()
    const [offset, length] = range
    if (offset !== cursor || !Number.isSafeInteger(length) || length < 0 || length > payload.length - cursor) throw invalid()
    record.bytes = Array.from(payload.subarray(cursor, cursor + length))
    cursor += length
  }
  if (cursor !== payload.length) throw invalid()
  return output
}

function base64Of(data: Uint8Array): string {
  let binary = ""
  for (let index = 0; index < data.length; index += 16384) binary += String.fromCharCode(...data.subarray(index, index + 16384))
  return btoa(binary)
}
