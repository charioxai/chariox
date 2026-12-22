// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { ClientStorage, ClientStorageKey, KernelId, KernelLink } from "@chariox/terminal-domain"
import { createSelfHostedControlPlane, pairKernel, parseTerminalPairingLink, storedKernelsKey } from "./index.js"

function memoryStorage(initial: Record<string, string> = {}): ClientStorage {
  const values = { ...initial }
  return {
    read: <T>(key: ClientStorageKey<T>) => values[key.name] === undefined ? undefined : key.parse(values[key.name]!),
    write: <T>(key: ClientStorageKey<T>, value: T) => { values[key.name] = key.serialize(value); return { saved: true } as const },
  }
}

function rawPairingLink(payload: unknown): string {
  return `chariox-terminal-pair-v1.${Buffer.from(JSON.stringify(payload)).toString("base64url")}`
}

test("parseTerminalPairingLink rejects malformed WebSocket URLs, embedded credentials, non-object JSON, and invalid UTF-8", () => {
  for (const relay_url of [
    "wss://",
    "wss://not a valid host/ws",
    "wss://user:pass@relay.example/ws",
    "ws://token@relay.example",
  ]) {
    const parsed = parseTerminalPairingLink(rawPairingLink({
      relay_url,
      relay_token: "secret",
      target_daemon_id: "daemon-1",
      terminal_id: "terminal-1",
    }))
    assert.equal(parsed.ok, false, `expected ${relay_url} to be rejected`)
  }

  const arrayLink = parseTerminalPairingLink(rawPairingLink(["not", "an", "object"]))
  assert.equal(arrayLink.ok, false)
  assert.match(arrayLink.ok ? "" : arrayLink.reason, /damaged/)

  const badUtf8 = `chariox-terminal-pair-v1.${Buffer.from([0x7b, 0xff, 0xfe, 0x7d]).toString("base64url")}`
  const parsedUtf8 = parseTerminalPairingLink(badUtf8)
  assert.equal(parsedUtf8.ok, false)
  assert.match(parsedUtf8.ok ? "" : parsedUtf8.reason, /damaged/)
})

test("storedKernelsKey rejects non-WebSocket relay URLs, whitespace-only fields, and empty pairing links", () => {
  const valid = {
    kernelId: "daemon-1",
    displayName: "studio",
    relayUrl: "wss://relay.example",
    relayToken: "secret",
    terminalId: "terminal-1",
    admission: { state: "paired" },
  }
  assert.equal(storedKernelsKey.parse(JSON.stringify([{ ...valid, relayUrl: "https://evil.example" }])), undefined)
  assert.equal(storedKernelsKey.parse(JSON.stringify([{ ...valid, relayUrl: "wss://user:pass@relay.example" }])), undefined)
  assert.equal(storedKernelsKey.parse(JSON.stringify([{ ...valid, relayToken: "   " }])), undefined)
  assert.equal(storedKernelsKey.parse(JSON.stringify([{ ...valid, admission: { state: "pairing", link: "   " } }])), undefined)
})

test("pairKernel refuses empty publicKeyThumbprint without sending JoinTerminalPairingLink and rejects non-object pairing replies", async () => {
  const sent: unknown[] = []
  const link: KernelLink = {
    kernelId: "daemon-1" as KernelId,
    async send<T>(request: unknown) {
      sent.push(request)
      return { TerminalPairingLinkJoined: { pairing: "not-an-object" } } as T
    },
    watchResources: async () => [],
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchSession: async () => {},
    unwatchSession: async () => {},
    status: () => ({ state: "ready", protocol: null }),
    onStatus: () => () => {},
    close: async () => {},
  }
  const kernel = {
    kernelId: "daemon-1",
    displayName: "studio",
    relayUrl: "wss://relay.example",
    relayToken: "secret",
    terminalId: "terminal-1",
    admission: { state: "pairing" as const, link: "chariox-terminal-pair-v1.abc" },
  }
  const emptyThumbprint = await pairKernel(link, kernel, "   ")
  assert.equal(emptyThumbprint.paired, false)
  assert.deepEqual(sent, [])

  const badReply = await pairKernel(link, kernel, "ab")
  assert.equal(badReply.paired, false)
  assert.match(badReply.paired ? "" : badReply.reason, /something other than a pairing/)
})

test("self-hosted grant rejects non-finite clock values with a clear error", async () => {
  const validLink = rawPairingLink({
    relay_url: "wss://relay.example",
    relay_token: "relay-secret",
    target_daemon_id: "daemon-1",
    terminal_id: "terminal-1",
  })
  const plane = createSelfHostedControlPlane(memoryStorage(), () => Number.NaN)
  assert.equal(plane.addKernel(validLink).saved, true)
  await assert.rejects(
    plane.relayAccess.grant({ targetDaemonId: "daemon-1" }),
    /non-finite timestamp/,
  )
})
