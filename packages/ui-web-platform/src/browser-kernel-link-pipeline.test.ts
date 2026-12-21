// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { KernelNeedsUpdate, webMinimumKernelProtocol, type KernelId, type RelayAccess, type RelayGrant } from "@chariox/terminal-domain"

import type { BrowserKernelBootstrap } from "@chariox/kernel-transport/browser-kernel-client"
import { openBrowserKernelLink, type KernelLinkClient } from "./browser-kernel-link.js"

// Relay round trips (webperf-r18, 2026-11-21, b3 attribution): a cold open waited for the kernel's status (RelayStatus) before it wrote
// any other request, so every first read paid one more round trip. A request that changes nothing in the kernel is now written as soon
// as the relay connection is open; its answer counts only once the status confirms the protocol the page assumed. A different protocol
// discards it and asks again the status-first way; a kernel too old for this web is Needs update exactly as before.
const kernelId = "kernel-a" as KernelId
const assumed = webMinimumKernelProtocol + 3

class StatusHeldClient implements KernelLinkClient {
  localDaemonProtocolVersion: number | undefined = assumed
  /** Each written request with the protocol the page assumed when it was written. */
  readonly written: { name: string; protocol: number | undefined }[] = []
  release!: () => void
  fail!: (error: Error) => void
  confirmed = assumed
  async connect() {}
  readProtocol() {
    this.written.push({ name: "RelayStatus", protocol: this.localDaemonProtocolVersion })
    return new Promise<void>((resolve, reject) => {
      this.release = () => { this.localDaemonProtocolVersion = this.confirmed; resolve() }
      this.fail = reject
    })
  }
  attachments = 0
  readonly detached: string[] = []
  /** Review c#788: a kernel whose detach answer never comes. */
  detachNeverAnswers = false
  async send<TResponse>(request: object): Promise<TResponse> {
    const name = Object.keys(request)[0]!
    const protocol = this.localDaemonProtocolVersion
    this.written.push({ name, protocol })
    if (name === "AttachSessionView") return { SessionViewAttached: { attachment: { id: `att-${++this.attachments}`, session_id: "r1" } }, protocol } as TResponse
    if (name === "DetachFromSession") {
      this.detached.push((request as { DetachFromSession: { attachment_id: string } }).DetachFromSession.attachment_id)
      if (this.detachNeverAnswers) return new Promise<TResponse>(() => {})
      return { DetachedFromSession: {} } as TResponse
    }
    return { answered: name, protocol } as TResponse
  }
  async subscribeToKernelEvents() {}
  async unsubscribeFromKernelEvents() {}
  async subscribeToRoomList() {}
  async watchKernelResources() { return [] }
  onKernelEvent() { return () => {} }
  onControlTransportLost() { return () => {} }
  async close() {}
}

function open(transport: StatusHeldClient, page?: { hide: () => void }) {
  const relayAccess = { issuer: "pasted", grant: async () => ({}) as RelayGrant } as unknown as RelayAccess<RelayGrant>
  const listeners = new Set<() => void>()
  if (page) page.hide = () => { for (const listener of listeners) listener() }
  return openBrowserKernelLink(kernelId, { relayAccess, publicKeyThumbprint: async () => "thumbprint", createClient: (_bootstrap: BrowserKernelBootstrap) => transport, reconnectDelayMs: 5,
    pageHide: listener => { listeners.add(listener); return () => { listeners.delete(listener) } } })
}
const attachView = { AttachSessionView: { session_id: "r1", client_id: "c1", capability_level: "FullTerminal", preferred_agent_id: null } }
const settle = (ms = 20) => new Promise(resolve => setTimeout(resolve, ms))
const names = (transport: StatusHeldClient) => transport.written.map(entry => entry.name)

test("RELAY-RTT a read-only request asked while the kernel's status is on its way is written at once, and answers once the status confirms the protocol", async () => {
  const transport = new StatusHeldClient()
  const link = open(transport)
  try {
    let answer: unknown = null
    const pending = link.send({ GetUserConfig: null }).then(value => { answer = value })
    await settle()
    assert.deepEqual(names(transport), ["RelayStatus", "GetUserConfig"], "written with the status request, not after its answer")
    assert.equal(answer, null, "its answer waits for the status")
    transport.release()
    await pending
    assert.deepEqual(answer, { answered: "GetUserConfig", protocol: assumed })
    assert.equal(names(transport).length, 2, "asked once")
    assert.equal(link.status().state, "ready")
  } finally { await link.close() }
})

test("RELAY-RTT a request that changes something still waits for the kernel's status", async () => {
  const transport = new StatusHeldClient()
  const link = open(transport)
  try {
    const pending = link.send({ SubmitPrompt: { session_id: "r1" } })
    await settle()
    assert.deepEqual(names(transport), ["RelayStatus"], "nothing that changes the kernel is written before its status")
    transport.release()
    await pending
    assert.deepEqual(names(transport), ["RelayStatus", "SubmitPrompt"])
  } finally { await link.close() }
})

test("RELAY-RTT a kernel answering another protocol than assumed: the early answer is never used, the request is asked again after the status", async () => {
  const transport = new StatusHeldClient()
  transport.confirmed = assumed + 1
  const link = open(transport)
  try {
    const pending = link.send({ GetUserConfig: null })
    await settle()
    transport.release()
    const answer = await pending
    assert.deepEqual(answer, { answered: "GetUserConfig", protocol: assumed + 1 }, "the answer used was asked under the confirmed protocol")
    assert.deepEqual(names(transport), ["RelayStatus", "GetUserConfig", "GetUserConfig"])
    assert.equal(link.status().state, "ready")
  } finally { await link.close() }
})

test("RELAY-RTT a kernel too old for this web: an early request fails as Needs update, the state is the same as today, and its answer never reaches the page", async () => {
  const transport = new StatusHeldClient()
  const link = open(transport)
  try {
    const pending = link.send({ GetUserConfig: null })
    await settle()
    transport.fail(new KernelNeedsUpdate(assumed - 400))
    await assert.rejects(pending, (error: unknown) => error instanceof KernelNeedsUpdate)
    await settle()
    assert.deepEqual(link.status(), { state: "needs-update", protocol: assumed - 400 })
  } finally { await link.close() }
})

// the Room's attach is the request the first transcript waits for. It is written with the status request too; it makes a view
// attachment, so whenever its answer will not be used (another protocol, a kernel too old, the page leaving first) that attachment is
// detached at once: nothing reaches the screen and nothing stays behind in the kernel.
test("RELAY-RTT the Room's attach goes out with the status request and its answer is used once the status confirms the protocol", async () => {
  const transport = new StatusHeldClient()
  const link = open(transport)
  try {
    const pending = link.send(attachView)
    await settle()
    assert.deepEqual(names(transport), ["RelayStatus", "AttachSessionView"])
    transport.release()
    const answer = await pending as { SessionViewAttached: { attachment: { id: string } } }
    assert.equal(answer.SessionViewAttached.attachment.id, "att-1")
    assert.deepEqual(transport.detached, [], "the attachment in use is kept")
  } finally { await link.close() }
})

test("RELAY-RTT another protocol than assumed: the early attachment is detached and the Room attaches again the status-first way", async () => {
  const transport = new StatusHeldClient()
  transport.confirmed = assumed + 1
  const link = open(transport)
  try {
    const pending = link.send(attachView)
    await settle()
    transport.release()
    const answer = await pending as { SessionViewAttached: { attachment: { id: string } } }
    assert.equal(answer.SessionViewAttached.attachment.id, "att-2", "the attachment used was made under the confirmed protocol")
    assert.deepEqual(transport.detached, ["att-1"], "the early one does not stay behind")
    assert.deepEqual(names(transport), ["RelayStatus", "AttachSessionView", "DetachFromSession", "AttachSessionView"])
  } finally { await link.close() }
})

test("RELAY-RTT a kernel too old for this web: the early attachment is detached before the link gives up, and the state is Needs update as today", async () => {
  const transport = new StatusHeldClient()
  const link = open(transport)
  try {
    const pending = link.send(attachView)
    await settle()
    transport.fail(new KernelNeedsUpdate(assumed - 400))
    await assert.rejects(pending, (error: unknown) => error instanceof KernelNeedsUpdate)
    await settle()
    assert.deepEqual(transport.detached, ["att-1"])
    assert.deepEqual(link.status(), { state: "needs-update", protocol: assumed - 400 })
  } finally { await link.close() }
})

test("RELAY-RTT the page leaving before the kernel's status answers detaches the early attachment", async () => {
  const transport = new StatusHeldClient()
  const page = { hide: () => {} }
  const link = open(transport, page)
  try {
    void link.send(attachView).catch(() => {})
    await settle()
    page.hide()
    await settle()
    assert.deepEqual(transport.detached, ["att-1"])
  } finally { await link.close() }
})

test("RELAY-RTT a link closed before the kernel's status answers detaches the early attachment", async () => {
  const transport = new StatusHeldClient()
  const link = open(transport)
  void link.send(attachView).catch(() => {})
  await settle()
  await link.close()
  assert.deepEqual(transport.detached, ["att-1"])
})

// Review c#788: the detach of an early attachment is cleanup. A detach answer that never comes must not hold the Room's attach on
// another protocol, or the link's close, for the request default (ten minutes): both go on within a short cleanup budget.
test("RELAY-RTT a detach that never answers does not hold the Room's new attach on another protocol", async () => {
  const transport = new StatusHeldClient()
  transport.confirmed = assumed + 1
  transport.detachNeverAnswers = true
  const link = open(transport)
  try {
    const pending = link.send(attachView)
    await settle()
    const started = Date.now()
    transport.release()
    const answer = await pending as { SessionViewAttached: { attachment: { id: string } } }
    assert.ok(Date.now() - started < 3_000, `the new attach waited ${Date.now() - started} ms for the detach`)
    assert.equal(answer.SessionViewAttached.attachment.id, "att-2")
    assert.deepEqual(transport.detached, ["att-1"], "the detach was still sent")
  } finally { await link.close() }
})

test("RELAY-RTT a detach that never answers does not hold the link's close", async () => {
  const transport = new StatusHeldClient()
  transport.detachNeverAnswers = true
  const link = open(transport)
  void link.send(attachView).catch(() => {})
  await settle()
  const started = Date.now()
  await link.close()
  assert.ok(Date.now() - started < 3_000, `close waited ${Date.now() - started} ms for the detach`)
  assert.deepEqual(transport.detached, ["att-1"])
})
