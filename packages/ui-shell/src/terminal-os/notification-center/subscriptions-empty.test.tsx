// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A person without subscriptions reads that there are none, and not before every connected machine has said so.
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { subscriptionsKnown } from "../data/use-person-subscriptions.js"
import { SubscriptionsView } from "./subscriptions-view.js"

test("the Subscriptions tab says that there are none once that is known", async t => {
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const show = (known: boolean) => act(async () => root.render(<SubscriptionsView navigator={{} as Navigator} entries={[]} known={known} kernels={[]} actions={{} as Parameters<typeof SubscriptionsView>[0]["actions"]} selected={null} select={() => {}} openTurn={() => {}} />))
  await show(false)
  assert.doesNotMatch(host.textContent ?? "", /No subscriptions/)
  await show(true)
  assert.match(host.textContent ?? "", /No subscriptions yet/)
})

test("a list is only called empty when every connected machine has answered", () => {
  const machine = (id: string, state: "connected" | "offline") => ({ id: id as KernelId, connectivity: { state } }) as Parameters<typeof subscriptionsKnown>[0][number]
  const answer = (id: string) => ({ kernel: id as KernelId, data: { subscriptions: [], responsibilities: [] } })
  assert.equal(subscriptionsKnown([machine("a", "connected")], []), false)
  assert.equal(subscriptionsKnown([machine("a", "connected"), machine("b", "connected")], [answer("a")]), false)
  assert.equal(subscriptionsKnown([machine("a", "connected"), machine("b", "offline")], [answer("a")]), true)
})
