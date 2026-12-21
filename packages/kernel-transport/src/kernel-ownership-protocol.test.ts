// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// refuse incompatible ownership contracts before wire dispatch.
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelClient } from "./browser-kernel-client.js"
import type { BrowserKernelRequestOptions } from "./browser-kernel-request-sender.js"

const requests = ["CloudRelayStatus", "StartCloudRelayLogin", "PollCloudRelayLogin", "LogoutCloudRelay", "ConnectCloudRelay", "IssueCloudRelayClientToken", "ResolveKernelClientConnection", "PreflightProviderAccountPortability"]

test("both Web send paths gate ownership at 491 and recheck refreshed targets", async () => {
  const client = new BrowserKernelClient({ relayUrl: "wss://relay.example/socket", relayToken: "fixture", relayTokenExpiresAt: "2999-01-01T00:00:00.000Z", target: { kernelRef: "k", daemonId: "k", status: "online", localDaemonProtocolVersion: 491 } })
  let version: number | undefined = 490
  Object.defineProperty(client, "localDaemonProtocolVersion", { get: () => version })
  const sender = (client as unknown as { requestSender: { send: unknown; sendTracked: unknown } }).requestSender
  let writes = 0, callerGuards = 0, refresh = false
  const write = async (_request: unknown, options: BrowserKernelRequestOptions) => {
    if (refresh) version = 490
    options.beforeSend?.({ connectionId: "new", target: { daemon_id: "k" } })
    writes++
    return { ok: true }
  }
  sender.send = write; sender.sendTracked = write
  try {
    for (const send of [client.send.bind(client), client.sendWithRelayTarget.bind(client)]) {
      for (const name of requests) {
        for (const old of [undefined, 478, 487, 490]) {
          version = old
          await assert.rejects(send({ [name]: {} }), /protocol 491.*Upgrade/)
        }
        version = 491; refresh = true
        await assert.rejects(send({ [name]: {} }, { beforeSend: () => { callerGuards++ } }), /protocol 491.*Upgrade/)
        refresh = false
      }
      assert.equal(writes, 0); assert.equal(callerGuards, 0)
    }
    version = 491
    await client.send({ CloudRelayStatus: null }, { beforeSend: () => { callerGuards++ } })
    assert.equal(writes, 1); assert.equal(callerGuards, 1)
    version = 487
    await client.send({ ListSessions: null })
    assert.equal(writes, 2)
  } finally { client.close() }
})
