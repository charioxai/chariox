// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { FakeKernel, id, mount } from "./shell-test-support.js"

async function openFeeds(t: Parameters<typeof mount>[0], receiver?: FakeKernel) {
  const shell = await mount(t, receiver ? {
    kernels: [receiver],
    entries: [
      { kernelId: id("k1"), displayName: "studio", issuer: "cloud", presence: "online" },
      { kernelId: receiver.kernelId, displayName: "Meadow", issuer: "cloud", presence: "online" },
    ],
  } : {})
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) return { Store: { result: { kind: "listed", apps: [], store_url: "https://registry.example.test", generated_at_ms: 1, expires_at_ms: 2 } } } as T
    return original<T>(request)
  }
  const recipient = receiver ?? shell.kernel
  recipient.notificationSubscriptions = ["feed", "app_event"].map((kind, i) => ({
    subscription: { subscription_id: "sub-" + i, session_id: "room-1", target_kind: "agent", agent_id: "agent-1" },
    source: { source_id: kind, kind, workflow_id: "p1", exit_node_id: "software_updates", display_name: i ? "Other source" : "Software updates · Garden", kernel_id: "k1" },
    subscriber_name: i ? "Other recipient" : "June", health: "ok", fired: receiver ? 1 : 0,
    options: [{ name: "security", value: true }],
  }))
  const waitFor = async (selector: string) => {
    for (let n = 0; n < 100 && !shell.doc.querySelector(selector); n++) {
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
    }
    assert.ok(shell.doc.querySelector(selector), selector)
  }
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1166 }) })
  await waitFor("[data-desktop-builtin='store']")
  await shell.click("[data-desktop-builtin='store']")
  await waitFor("[data-store-section='feeds']")
  if (receiver) await act(async () => { receiver.setStatus({ state: "ready", protocol: 1166 }) })
  await shell.click("[data-store-section='feeds']")
  await shell.click("[data-store-filter='subscribed']")
  await waitFor("[data-store-card='software-updates']")
  const store = shell.doc.querySelector("[data-store-window]")!
  return { shell, store, waitFor }
}

test("the Store shows feed subscriptions from the Notification center without creating a second list", async t => {
  const { shell, store } = await openFeeds(t)
  assert.match(store.textContent!, /Main: security warnings go to June/)
  assert.doesNotMatch(store.textContent!, /Garden|Other recipient|Other source/)
  await shell.click("[data-store-card='software-updates']")
  assert.match(store.textContent!, /Latest updates/)
  assert.match(store.textContent!, /Nothing yet/)
  assert.doesNotMatch(store.textContent!, /Example of/)
  await shell.click("[data-store-back]")
  await shell.click("[data-store-section='apps']")
  assert.equal(store.querySelector("[data-store-card='software-updates']"), null)
})

test("the Store keeps a loaded delivery when the receiving machine disconnects", async t => {
  const receiver = new FakeKernel(id("receiver"))
  const title = "A warning affects pine-kit 2.4.0."
  receiver.notificationTraces["sub-0"] = [
    { occurrence_id: "sent", title, at_ms: Date.now(), outcome: "delivered" },
  ]
  const { shell, store, waitFor } = await openFeeds(t, receiver)
  await shell.click("[data-store-card='software-updates']")
  await waitFor("[data-store-detail='software-updates'] time")
  const detail = () => store.querySelector("[data-store-detail='software-updates']")?.textContent ?? ""
  assert.ok(detail().includes(title))
  await act(async () => {
    receiver.setStatus({ state: "reconnecting", reason: "Connection lost", networkOffline: true })
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.ok(detail().includes(title), detail())
  assert.doesNotMatch(detail(), /Connect .* to see updates/)
  // A newly opened detail has no trace yet. It must still explain how to load it.
  await shell.click("[data-store-back]")
  await shell.click("[data-store-card='software-updates']")
  assert.match(detail(), /Connect .* to see updates/)
})

test("Add subscription opens one project, recipient and update picker and Cancel leaves the list alone", async t => {
  const { shell, store, waitFor } = await openFeeds(t)
  await shell.click("[data-store-card='software-updates']")
  const before = store.textContent
  await shell.click("[data-store-action='subscribe']")
  const dialog = "[data-feed-subscribe]"
  await waitFor(dialog)
  for (const label of ["Project", "Send to", "Updates"]) {
    assert.ok(shell.doc.querySelector(dialog + ' button[aria-label="' + label + '"]'), label)
  }
  assert.equal(shell.doc.querySelector(dialog + " select"), null)
  assert.match(shell.doc.querySelector(dialog)!.textContent!, /Main/)
  await shell.click(dialog + ' button[aria-label="Updates"]')
  await shell.click('[data-choice="security"]')
  assert.match(shell.doc.querySelector(dialog)!.textContent!, /Security only/)
  await shell.click("[data-feed-cancel]")
  assert.equal(store.textContent, before)
})
