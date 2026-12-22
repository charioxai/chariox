// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, decodeWindowResources, type KernelContactsClient, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { DataProvider } from "../../data/data-context.js"
import { ContactsWindow } from "./contacts-window.js"

// Contacts is drawn here without its chunk, which loads the window resources' decoders before the first read.
await decodeWindowResources()

const testKernel = {
  id: "phone-1" as KernelId,
  name: "Test phone",
  machineName: "oneplus6",
  connectivity: { state: "connected", protocol: 1041 },
  projects: [],
} as unknown as OutlineKernel

async function flush(): Promise<void> {
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 0))
  })
}

/** A Contacts client whose list request the kernel refuses; the window asks nothing else in these states. */
const failingListClient = (failure: Error) => ({
  kernelId: testKernel.id,
  list: async () => { throw failure },
}) as unknown as KernelContactsClient

function kernelFailure(message: string, code: string): Error {
  return Object.assign(new Error(message), { code })
}

async function renderListState(client: KernelContactsClient): Promise<{ readonly text: string; readonly unmount: () => void }> {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  await act(async () => {
    root.render(
      <DataProvider store={createDataStore({ principal: "person", persistence: null })}>
        <ContactsWindow client={client} initial={testKernel.id} kernels={[testKernel]} />
      </DataProvider>,
    )
  })
  await flush()
  const box = host.querySelector("[data-phone-contacts-unavailable]")
  return {
    text: box?.textContent ?? "",
    unmount: () => { act(() => root.unmount()); host.remove() },
  }
}

test("Row 1145: a machine with no address book shows a clean no-address-book state, never the kernel's wording", async () => {
  const absent = await renderListState(failingListClient(kernelFailure(
    "This machine has no address book: evolution-data-server is not installed for the kernel's user. That is normal for a server; contacts are kept on a phone or a desktop.",
    "contacts_absent",
  )))
  try {
    assert.equal(absent.text, "This machine has no address book.")
  } finally {
    absent.unmount()
  }
  // A kernel running without a desktop session has no D-Bus session bus, so no address book either.
  const noSession = await renderListState(failingListClient(kernelFailure("This machine has no D-Bus session bus.", "device_bus_unavailable")))
  try {
    assert.equal(noSession.text, "This machine has no address book.")
  } finally {
    noSession.unmount()
  }
})

test("Row 1145: a refused list request reads as contacts that could not load, not as request-validation text", async () => {
  const refused = await renderListState(failingListClient(kernelFailure(
    "A list holds 1 to 200 contacts. Send a limit in that range, and a query to narrow the list.",
    "contacts_limit_invalid",
  )))
  try {
    assert.equal(refused.text, "Could not load contacts.")
  } finally {
    refused.unmount()
  }
})
