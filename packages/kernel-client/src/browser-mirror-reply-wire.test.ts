import assert from "node:assert/strict"
import test from "node:test"
import * as browser from "./browser-relay-crypto.js"
import * as native from "./relay-crypto.js"
import { decodeTerminalOutput } from "./terminal-output-wire.js"

function frame(header: unknown, payload: Uint8Array) {
  const json = Buffer.from(JSON.stringify(header))
  const size = Buffer.alloc(4); size.writeUInt32BE(json.length)
  return Buffer.concat([Buffer.from("CXT1"), size, json, payload])
}

const body = Buffer.from([1, 2, 3, 250, 251])
const font = Buffer.from([9, 8, 7])

test("a mirror reply gets its deflated body and whole resources back as base64 text", () => {
  const header = { KernelBrowser: { result: { wire: 2, sequence: 3, packet_base64: [0, 5], resources: [{ key: "f", data_base64: [5, 3] }, { key: "s", data_base64: "QUJD" }] } } }
  assert.deepEqual(decodeTerminalOutput(frame(header, Buffer.concat([body, font]))), {
    KernelBrowser: { result: { wire: 2, sequence: 3, packet_base64: body.toString("base64"), resources: [{ key: "f", data_base64: font.toString("base64") }, { key: "s", data_base64: "QUJD" }] } },
  })
})

test("a mirror reply refuses a range that leaves its payload", () => {
  for (const [range, payload] of [[[0, 9], body], [[1, 4], body], [[0, 4], body]] as const) {
    assert.throws(() => decodeTerminalOutput(frame({ KernelBrowser: { result: { packet_base64: range } } }, payload)))
  }
})

test("a reader of the decoded object takes the deflated body as bytes, a screenshot's picture as base64", () => {
  const header = { KernelBrowser: { result: { wire: 2, sequence: 3, packet_base64: [0, 5], resources: [{ key: "f", data_base64: [5, 3] }] } } }
  assert.deepEqual(decodeTerminalOutput(frame(header, Buffer.concat([body, font])), true), {
    KernelBrowser: { result: { wire: 2, sequence: 3, packet: new Uint8Array(body), resources: [{ key: "f", data_base64: font.toString("base64") }] } },
  })
  assert.deepEqual(decodeTerminalOutput(frame({ KernelBrowser: { result: { mime_type: "image/png", data_base64: [0, 3] } } }, font)), {
    KernelBrowser: { result: { mime_type: "image/png", data_base64: font.toString("base64") } },
  })
})

test("a mirror_subscribe reply's inline initial_packet unpacks its deflated body and resources", async () => {
  const inlineBody = Buffer.from("abcde", "utf8")
  const inlineResource = Buffer.from("123", "utf8")
  const header = {
    KernelBrowser: {
      result: {
        subscription_id: "s1",
        wire: 2,
        initial_packet: {
          wire: 2,
          reset: true,
          sequence: 1,
          packet_base64: [0, inlineBody.length],
          resources: [
            { key: "f", data_base64: [inlineBody.length, inlineResource.length] },
            { key: "retained", data_base64: "" },
          ],
        },
      },
    },
  }
  const wire = frame(header, Buffer.concat([inlineBody, inlineResource]))
  const expectedBase64 = {
    KernelBrowser: {
      result: {
        subscription_id: "s1",
        wire: 2,
        initial_packet: {
          wire: 2,
          reset: true,
          sequence: 1,
          packet_base64: inlineBody.toString("base64"),
          resources: [
            { key: "f", data_base64: inlineResource.toString("base64") },
            { key: "retained", data_base64: "" },
          ],
        },
      },
    },
  }
  const expectedRaw = {
    KernelBrowser: {
      result: {
        subscription_id: "s1",
        wire: 2,
        initial_packet: {
          wire: 2,
          reset: true,
          sequence: 1,
          packet: new Uint8Array(inlineBody),
          resources: [
            { key: "f", data_base64: inlineResource.toString("base64") },
            { key: "retained", data_base64: "" },
          ],
        },
      },
    },
  }
  assert.deepEqual(decodeTerminalOutput(wire, false), expectedBase64)
  assert.deepEqual(decodeTerminalOutput(wire, true), expectedRaw)

  const browserRecipient = await browser.createRelayKeypair()
  const encryptedForBrowser = native.encryptRelayPayload(browserRecipient.publicKeyBase64, wire)
  assert.deepEqual(
    await browser.decryptRelayEvent(browserRecipient.privateKey, encryptedForBrowser.payload),
    expectedRaw,
  )
  assert.deepEqual(
    JSON.parse(await browser.decryptRelayPayload(browserRecipient.privateKey, encryptedForBrowser.payload)),
    expectedBase64,
  )
  const nativeRecipient = native.createRelayKeypair()
  const encryptedForNative = native.encryptRelayPayload(nativeRecipient.publicKeyBase64, wire)
  assert.deepEqual(
    JSON.parse(native.decryptRelayPayload(nativeRecipient.privateKey, encryptedForNative.payload)),
    expectedBase64,
  )
})

test("a mirror_subscribe reply refuses invalid inline initial_packet byte ranges", () => {
  for (const [packetRange, resourceRange, payload] of [
    [[0, 6], [5, 3], Buffer.from("abcde123")],
    [[1, 4], [5, 3], Buffer.from("abcde123")],
    [[0, 5], [5, 4], Buffer.from("abcde123")],
    [[0, 5], [5, 2], Buffer.from("abcde123")],
  ] as const) {
    assert.throws(
      () => decodeTerminalOutput(frame({
        KernelBrowser: {
          result: {
            initial_packet: {
              packet_base64: packetRange,
              resources: [{ data_base64: resourceRange }],
            },
          },
        },
      }, payload)),
      /invalid terminal output event/,
    )
  }
})
