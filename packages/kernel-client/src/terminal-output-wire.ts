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
  let event: unknown
  try { event = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(8, 8 + size))) }
  catch { throw invalid() }
  if (!event || typeof event !== "object" || Array.isArray(event)) throw invalid()
  const output = event as Record<string, unknown>
  const payload = bytes.subarray(8 + size)
  if (Object.keys(output).length === 1 && output.RoomTerminal) {
    if (typeof output.RoomTerminal !== "object" || Array.isArray(output.RoomTerminal)) throw invalid()
    const room = output.RoomTerminal as { result?: { result?: string; output?: Record<string, unknown>; snapshot?: Record<string, unknown> } }
    const result = room.result
    const body = result?.result === "output" ? result.output : result?.result === "snapshot" ? result.snapshot : null
    if (!body || typeof body !== "object" || Array.isArray(body)) throw invalid()
    const fields: readonly (readonly [string, "base64" | "text"])[] = result!.result === "output"
      ? [["data_base64", "base64"]]
      : [["screen_ansi_base64", "base64"], ["screen_text", "text"], ["scrollback_text", "text"]]
    let cursor = 0
    for (const [key, encoding] of fields) {
      const range = body[key]
      if (!Array.isArray(range) || range.length !== 2) throw invalid()
      const [offset, length] = range
      if (offset !== cursor || !Number.isSafeInteger(length) || length < 0 || length > payload.length - cursor) throw invalid()
      const data = payload.subarray(cursor, cursor + length)
      if (encoding === "text") {
        try { body[key] = new TextDecoder("utf-8", { fatal: true }).decode(data) }
        catch { throw invalid() }
      } else {
        body[key] = base64Of(data)
      }
      cursor += length
    }
    if (cursor !== payload.length) throw invalid()
    return output
  }
  // A Browser reply keeps its bytes raw, in this order: a mirror packet's deflated body (handed on as bytes, `packet`),
  // each whole resource, an inline subscribe `initial_packet` in the same order, then a picture's pixels.
  if (Object.keys(output).length === 1 && output.KernelBrowser) {
    if (typeof output.KernelBrowser !== "object" || Array.isArray(output.KernelBrowser)) throw invalid()
    const result = (output.KernelBrowser as { result?: Record<string, unknown> }).result
    if (!result || typeof result !== "object" || Array.isArray(result)) throw invalid()
    const holders: [Record<string, unknown>, string][] = []
    const collectPacket = (packet: Record<string, unknown>) => {
      holders.push([packet, "packet_base64"])
      if (packet.resources !== undefined && !Array.isArray(packet.resources)) throw invalid()
      if (Array.isArray(packet.resources)) {
        for (const resource of packet.resources) {
          if (resource && typeof resource === "object" && !Array.isArray(resource)) {
            holders.push([resource as Record<string, unknown>, "data_base64"])
          }
        }
      }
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
    output.bytes = new Uint8Array(payload)
    return output
  }
  const records: unknown = output.event === "terminal_output" ? output.records
    : Object.keys(output).length === 1 && output.TerminalOutput
      && typeof output.TerminalOutput === "object" && !Array.isArray(output.TerminalOutput)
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

/** The JSON text of a decoded event: the raw bytes of a pushed Room terminal page become the number array that terminal output records use. */
export function terminalOutputJson(event: Record<string, unknown>): string {
  return JSON.stringify(event, (_key, value) => (value instanceof Uint8Array ? Array.from(value) : value))
}

function base64Of(data: Uint8Array): string {
  let binary = ""
  for (let index = 0; index < data.length; index += 16384) binary += String.fromCharCode(...data.subarray(index, index + 16384))
  return btoa(binary)
}
