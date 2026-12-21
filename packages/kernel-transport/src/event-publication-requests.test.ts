// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  kernelSupportsEventConnectionLifecycle,
  installEventConnectionRequest,
  listEventConnectionsRequest,
  observeEventConnectionAuthorizationRequest,
  reconnectEventConnectionRequest,
  removeEventConnectionRequest,
  testEventConnectionRequest,
} from "./event-publication-requests.js"

test("browser negotiates reusable connection lifecycle at protocol 257", () => {
  assert.equal(kernelSupportsEventConnectionLifecycle(null), false)
  assert.equal(kernelSupportsEventConnectionLifecycle(256), false)
  assert.equal(kernelSupportsEventConnectionLifecycle(257), true)
})

test("browser notification center requests match kernel protocol 253", () => {
  assert.deepEqual(listEventConnectionsRequest({ generatorId: "dev.chariox.github", cursor: "next", limit: 12 }), {
    ListEventConnections: { generator_id: "dev.chariox.github", cursor: "next", limit: 12 },
  })
  assert.deepEqual(installEventConnectionRequest("dev.chariox.github", "https://app.example.test"), {
    InstallEventConnection: { generator_id: "dev.chariox.github", return_url: "https://app.example.test" },
  })
  assert.deepEqual(observeEventConnectionAuthorizationRequest("authorization-1"), {
    ObserveEventConnectionAuthorization: { authorization_id: "authorization-1" },
  })
  assert.deepEqual(reconnectEventConnectionRequest("connection-1"), {
    ReconnectEventConnection: { connection_id: "connection-1", return_url: null },
  })
  assert.deepEqual(testEventConnectionRequest("connection-1", "pull_request.opened"), {
    TestEventConnection: { connection_id: "connection-1", event_type: "pull_request.opened" },
  })
  assert.deepEqual(removeEventConnectionRequest("connection-1", true), {
    RemoveEventConnection: { connection_id: "connection-1", confirm: true },
  })
})
