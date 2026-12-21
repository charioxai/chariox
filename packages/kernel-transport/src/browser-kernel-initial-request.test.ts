// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// one ordinary request may overlap relay admission.
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelInitialRequest } from "./browser-kernel-initial-request.js"

test("initial attach can write after client_connect, before client_connected", async () => {
  const initial = new BrowserKernelInitialRequest(Promise.resolve("cached-key"), () => {})
  const socket = {} as WebSocket
  const binding = await initial.claim({ AttachSessionView: {} }, async () => socket)
  assert.ok(binding)
  initial.admissionSent(socket)
  assert.equal(await binding.socket, socket)
  let admitted=false
  void binding.admitted.then(() => { admitted=true })
  await Promise.resolve()
  assert.equal(admitted,false)
  initial.admitted(socket,"cached-key")
  assert.equal(await binding.admitted,true)
  assert.equal(await initial.claim({ AttachSessionView: {} }, async () => socket),null)
})

test("rotation falls back, unrelated commands never speculate, stale auth cannot write", async () => {
  let current=true
  const initial = new BrowserKernelInitialRequest(Promise.resolve("old-key"), () => {if(!current)throw Error("stale")})
  const socket = {} as WebSocket
  assert.equal(await initial.claim({ RenameSession: {} }, async () => socket),null)
  const binding = await initial.claim({ AttachSessionView: {} }, async () => socket)
  assert.ok(binding)
  initial.admissionSent(socket)
  initial.admitted(socket,"new-key")
  assert.equal(await binding.admitted,false)
  current=false
  assert.throws(binding.assertCurrent,/stale/)
})

test("a blocked key cache never delays an already admitted first visit", async () => {
  const socket={} as WebSocket
  const initial=new BrowserKernelInitialRequest(new Promise(()=>{}),()=>{})
  const claim=initial.claim({AttachSessionView:{}},async()=>socket)
  initial.admitted(socket,"fresh-key")
  assert.equal(await Promise.race([claim,new Promise(resolve=>setTimeout(()=>resolve("blocked"),50))]),null)
})

test("after the first admission later handshakes never re-run the authentication fence", () => {
  let current = true
  const initial = new BrowserKernelInitialRequest(Promise.resolve("cached-key"), () => { if (!current) throw Error("stale") })
  const socket = {} as WebSocket
  initial.admitted(socket, "cached-key")
  current = false
  assert.doesNotThrow(() => initial.admissionSent(socket))
  assert.doesNotThrow(() => initial.admitted(socket, "cached-key"))
})

test("a first attach after the initial handshake retired is ordinary and never re-runs the authentication fence", async () => {
  let current = true
  const initial = new BrowserKernelInitialRequest(Promise.resolve("cached-key"), () => { if (!current) throw Error("stale") })
  const socket = {} as WebSocket
  // The early client connected without an attach (Room list), then authentication recovered.
  initial.admitted(socket, "cached-key")
  current = false
  assert.equal(await initial.claim({ AttachSessionView: {} }, async () => socket), null)
})

test("claim returns null without emitting a rejected binding when the handshake retires before cachedKey resolves", async () => {
  const unhandled: unknown[] = []
  const onUnhandled = (reason: unknown) => { unhandled.push(reason) }
  process.on("unhandledRejection", onUnhandled)
  try {
    // Case 1: connect() fails synchronously/immediately before cachedKey settles.
    const failed = new BrowserKernelInitialRequest(Promise.resolve("cached-key"), () => {})
    const failedBinding = await failed.claim({ AttachSessionView: {} }, () => Promise.reject(new Error("connect_failed")))
    assert.equal(failedBinding, null, "retired failed handshake must not return a speculative binding")

    // Case 2: admitted() completes in the same turn while cachedKey already resolved, then auth rotates.
    let current = true
    const admitted = new BrowserKernelInitialRequest(Promise.resolve("cached-key"), () => { if (!current) throw new Error("stale") })
    const socket = {} as WebSocket
    const claim = admitted.claim({ AttachSessionView: {} }, async () => socket)
    admitted.admitted(socket, "cached-key")
    current = false
    assert.equal(await claim, null, "already-admitted handshake returns null instead of re-running auth fence")

    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(unhandled.length, 0, "retired claim must not leave an unhandled rejected admitted promise")
  } finally {
    process.off("unhandledRejection", onUnhandled)
  }
})
