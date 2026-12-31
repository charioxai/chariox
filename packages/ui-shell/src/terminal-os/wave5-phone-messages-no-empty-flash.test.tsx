// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelContactsClient, KernelId, KernelMessagesClient, KernelPhoneClient, OutlineKernel } from "@chariox/terminal-domain"
import { PhoneWindow } from "./programs/phone/phone-window.js"
import { MessagesWindow } from "./programs/messages/messages-window.js"

const kPhone = "k-phone" as KernelId
const kernels: readonly OutlineKernel[] = [
  {
    id: kPhone,
    name: "Pocket",
    machineName: "Pocket",
    connectivity: { state: "connected", protocol: 1052 },
    availability: { listed: true, shown: true, machineUp: true },
    rooms: [],
    projects: [],
  } as unknown as OutlineKernel,
]

const emptyContactsClient: KernelContactsClient = {
  kernelId: kPhone,
  list: async () => [],
  status: async () => ({ configured: true, count: 0 }),
  watch: () => () => {},
} as unknown as KernelContactsClient

test("Wave 5: PhoneWindow Recents never flashes 'No recent calls.' before history loads, then reveals real state", async t => {
  let resolveHistory!: (calls: readonly never[]) => void
  const historyPromise = new Promise<readonly never[]>(r => { resolveHistory = r })
  const fakePhoneClient: KernelPhoneClient = {
    kernelId: kPhone,
    status: async () => ({ voice_capable: true, open_calls: [], missed_count: 0 }),
    history: () => historyPromise,
    markMissedSeen: async () => {},
    onEvent: () => () => {},
  } as unknown as KernelPhoneClient

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(
      <PhoneWindow
        client={fakePhoneClient}
        contactsClient={emptyContactsClient}
        initial={kPhone}
        initialTab="recents"
        kernels={kernels}
      />,
    )
  })
  await act(async () => { await new Promise(r => setTimeout(r, 10)) })

  // While history() is still pending, PhoneRecents must NOT flash the false empty message "No recent calls."
  assert.doesNotMatch(host.textContent ?? "", /No recent calls\./, "must not lie 'No recent calls.' while history is still loading")
  assert.ok(host.querySelector('[data-phone-recents-loading][data-deferred-loading="true"]'), "pending recents uses deferred-loading placeholder")

  // Once history resolves empty, it shows the honest empty copy.
  await act(async () => {
    resolveHistory([])
    await new Promise(r => setTimeout(r, 15))
  })
  assert.match(host.textContent ?? "", /No recent calls\./, "shows empty copy once history confirms empty")
})

test("Wave 5: MessagesWindow thread list never flashes 'No conversations yet.' before threadsLoaded is true", async t => {
  let resolveThreads!: (reply: { readonly threads: readonly never[] }) => void
  const threadsPromise = new Promise<{ readonly threads: readonly never[] }>(r => { resolveThreads = r })
  const fakeMessagesClient: KernelMessagesClient = {
    kernelId: kPhone,
    status: async () => ({ sms_capable: true, unread_count: 0, rules: [] }),
    listThreads: () => threadsPromise,
    listMessages: async () => [],
    onEvent: () => () => {},
  } as unknown as KernelMessagesClient

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(
      <MessagesWindow
        client={fakeMessagesClient}
        contactsClient={emptyContactsClient}
        initial={kPhone}
        kernels={kernels}
      />,
    )
  })
  await act(async () => { await new Promise(r => setTimeout(r, 10)) })

  assert.doesNotMatch(host.textContent ?? "", /No conversations yet\./, "must not lie 'No conversations yet.' while threads are still loading")
  assert.ok(host.querySelector('[data-messages-threads-loading][data-deferred-loading="true"]'), "pending thread list uses deferred-loading placeholder")

  await act(async () => {
    resolveThreads({ threads: [] })
    await new Promise(r => setTimeout(r, 15))
  })
  assert.match(host.textContent ?? "", /No conversations yet\./, "shows empty copy once threadsLoaded confirms empty")
})
