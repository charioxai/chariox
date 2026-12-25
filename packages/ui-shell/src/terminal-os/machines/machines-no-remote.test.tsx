// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, createStore, noKernels, type KernelId, type KernelsState, type MachinesState, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { LocalDeviceKernelContext } from "../use-dictation.js"
import { MachinesWindow } from "./machines-window.js"

const thisDevice = "k1" as KernelId
const webOlder = {
  reason: "The web is too old",
  next_step: "Update the web to connect",
  since_ms: 1,
  next_retry_at_ms: 2,
}

/** Machines on a page of `device`, whose kernel answers its relay status with `refused`. */
async function machines(device: KernelId | null, refused: () => typeof webOlder | undefined) {
  const asked: unknown[] = []
  const navigator = {
    machines: createStore<MachinesState>({
      phase: "known", from: thisDevice, at: 1, directory: null, listed: {}, offline: [], directories: {}, protocols: new Map(),
      names: {}, renamedFrom: {}, transitionedFrom: {}, kernelNames: new Map(), kernelTransitionedFrom: new Map(),
      inventoried: new Set(), carried: {}, carriedOffline: [], renewing: false,
    }),
    kernels: createStore<KernelsState>(noKernels),
    watchResource: () => () => {},
    readResource: () => ({ phase: "known", value: null, renewing: false, error: null }),
    watchKernelRemovals: () => () => {},
    requestKernel: async (kernel: KernelId, request: unknown) => {
      asked.push([kernel, request])
      return { RelayStatus: { status: { configured: true, connected: false, registration_refused: refused() } } }
    },
  } as unknown as Navigator
  const host = document.createElement("div")
  document.body.append(host)
  const data = createDataStore({ principal: "person-1", persistence: null })
  const root = createRoot(host)
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  const draw = async (active: boolean) => {
    await act(async () => root.render(<DataProvider store={data}><LocalDeviceKernelContext.Provider value={device}>
      <MachinesWindow navigator={navigator} outline={[] as OutlineKernel[]} notify={() => {}} active={active} />
    </LocalDeviceKernelContext.Provider></DataProvider>))
    await settle()
  }
  await draw(true)
  return { asked, draw, words: () => host.querySelector("[data-machines-no-remote]")?.textContent ?? null, close: async () => { await act(async () => root.unmount()); host.remove() } }
}

test("row 1700: Machines on the device says that the web is older and what to do, until the web is updated", async () => {
  let refused: typeof webOlder | undefined = webOlder
  const view = await machines(thisDevice, () => refused)
  assert.equal(view.words(), "This device has no remote connection. The web is too old. Update the web to connect.")
  assert.deepEqual(view.asked, [[thisDevice, { RelayStatus: null }]])
  refused = undefined
  await view.draw(false)
  await view.draw(true)
  assert.equal(view.words(), null, "gone once the device is connected")
  await view.close()
})

test("row 1700: a page that is not the device's own asks nothing and says nothing", async () => {
  const view = await machines(null, () => webOlder)
  assert.equal(view.words(), null)
  assert.deepEqual(view.asked, [])
  await view.close()
})
