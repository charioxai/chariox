// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A person without subscriptions reads that there are none, and not before every machine that can be reached has said so.
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, personSubscriptionsResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { subscriptionsKnown, usePersonSubscriptions } from "../data/use-person-subscriptions.js"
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

type Kernels = Parameters<typeof usePersonSubscriptions>[1]
const machine = (id: string, state: string) => ({ id: id as KernelId, name: id, connectivity: { state }, projects: [] }) as unknown as Kernels[number]

test("a remembered empty list is not called empty until its machine has answered, again after each opening of the tab", async t => {
  const store = createDataStore({ principal: "person-1", persistence: null }), id = "a" as KernelId
  store.put(personSubscriptionsResource, id, undefined, { subscriptions: [], responsibilities: [] })
  const asked: { answer: () => void }[] = []
  const navigator = {
    requestKernel: () => new Promise(resolve => { asked.push({ answer: () => resolve({ NotificationSubscriptions: { subscriptions: [], responsibilities: [] } }) }) }),
    watchKernelResource: (_kernel: KernelId, _resource: unknown, _params: unknown, _options: unknown, changed: () => void) => { changed(); return () => {} },
  } as unknown as Navigator
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const Tab = ({ kernels, shown }: { readonly kernels: Kernels; readonly shown: boolean }) => <>{String(usePersonSubscriptions(navigator, kernels, shown).known)}</>
  const show = async (state: string, shown = true) => { const kernels = [machine("a", state)]; await act(async () => root.render(<DataProvider store={store}><Tab kernels={kernels} shown={shown} /></DataProvider>)); return host.textContent }
  const answer = () => act(async () => { asked.at(-1)!.answer() })
  assert.equal(await show("connecting"), "false", "only remembered")
  assert.equal(await show("connected"), "false", "asked, not answered")
  await answer(); assert.equal(host.textContent, "true")
  assert.equal(await show("connected", false), "false")
  assert.equal(await show("connected"), "false", "opened again: what was known may have changed meanwhile")
  await answer(); assert.equal(host.textContent, "true")
})

test("every machine that can be reached has to answer, one that is away does not", () => {
  const known = (kernels: Kernels, ...answered: string[]) => subscriptionsKnown(kernels, new Set(answered as KernelId[]))
  assert.equal(known([machine("a", "connected")]), false)
  assert.equal(known([machine("a", "connected"), machine("b", "connected")], "a"), false)
  assert.equal(known([machine("a", "connected"), machine("b", "reconnecting")], "a"), false)
  assert.equal(known([machine("a", "connected"), machine("b", "unknown")], "a"), false)
  assert.equal(known([machine("a", "connected"), machine("b", "offline")], "a"), true)
})
