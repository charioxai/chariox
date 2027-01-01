// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

test("the Store shows feed subscriptions from the Notification center without creating a second list", async t => {
  const shell = await mount(t, {})
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) return { Store: { result: { kind: "listed", apps: [], store_url: "https://registry.example.test", generated_at_ms: 1, expires_at_ms: 2 } } } as T
    return original<T>(request)
  }
  shell.kernel.notificationSubscriptions = ["feed", "app_event"].map((kind, i) => ({
    subscription: { subscription_id: "sub-" + i, session_id: "room-1", target_kind: "agent", agent_id: "agent-1" },
    source: { source_id: kind, kind, workflow_id: "p1", exit_node_id: "software_updates", display_name: i ? "Other source" : "Software updates · Garden", kernel_id: "k1" },
    subscriber_name: i ? "Other recipient" : "June", health: "ok", fired: 0,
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
  await shell.click("[data-store-section='feeds']")
  await shell.click("[data-store-filter='subscribed']")
  await waitFor("[data-store-card='software-updates']")
  const store = shell.doc.querySelector("[data-store-window]")!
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
