// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { decodeTerminalOutput } from "./relay-terminal-output.js"

function encodeCxt1(header: Record<string, unknown>, payload: Uint8Array): Uint8Array {
  const headerBytes = new TextEncoder().encode(JSON.stringify(header))
  const out = new Uint8Array(8 + headerBytes.length + payload.length)
  out.set([0x43, 0x58, 0x54, 0x31], 0)
  new DataView(out.buffer).setUint32(4, headerBytes.length)
  out.set(headerBytes, 8)
  out.set(payload, 8 + headerBytes.length)
  return out
}

test("decodeTerminalOutput reuses a shared TextDecoder and checks single-key envelopes without repeated Object.keys", () => {
  const ansi = new TextEncoder().encode("hi")
  const screen = new TextEncoder().encode("screen text")
  const scrollback = new TextEncoder().encode("scrollback text")
  const payload = new Uint8Array(ansi.length + screen.length + scrollback.length)
  payload.set(ansi, 0)
  payload.set(screen, ansi.length)
  payload.set(scrollback, ansi.length + screen.length)

  const snapshotFrame = encodeCxt1({
    RoomTerminal: {
      result: {
        result: "snapshot",
        snapshot: {
          screen_ansi_base64: [0, ansi.length],
          screen_text: [ansi.length, screen.length],
          scrollback_text: [ansi.length + screen.length, scrollback.length],
        },
      },
    },
  }, payload)

  const terminalFrame = encodeCxt1({
    TerminalOutput: {
      records: [{ bytes: [0, ansi.length] }],
    },
  }, ansi)

  const OriginalTextDecoder = globalThis.TextDecoder
  const originalObjectKeys = Object.keys
  let decodersConstructed = 0
  let objectKeysCalls = 0

  class CountingTextDecoder extends OriginalTextDecoder {
    constructor(...args: ConstructorParameters<typeof TextDecoder>) {
      super(...args)
      decodersConstructed += 1
    }
  }
  globalThis.TextDecoder = CountingTextDecoder as unknown as typeof TextDecoder
  Object.keys = ((obj: object) => {
    objectKeysCalls += 1
    return originalObjectKeys(obj)
  }) as typeof Object.keys

  try {
    const decodedSnapshot = decodeTerminalOutput(snapshotFrame) as {
      RoomTerminal: { result: { snapshot: { screen_text: string; scrollback_text: string } } }
    }
    assert.equal(decodedSnapshot.RoomTerminal.result.snapshot.screen_text, "screen text")
    assert.equal(decodedSnapshot.RoomTerminal.result.snapshot.scrollback_text, "scrollback text")

    const decodedTerminal = decodeTerminalOutput(terminalFrame) as {
      TerminalOutput: { records: Array<{ bytes: number[] }> }
    }
    assert.deepEqual(decodedTerminal.TerminalOutput.records[0]?.bytes, [...ansi])

    assert.equal(decodersConstructed, 0)
    assert.equal(objectKeysCalls, 0)
  } finally {
    globalThis.TextDecoder = OriginalTextDecoder
    Object.keys = originalObjectKeys
  }
})
