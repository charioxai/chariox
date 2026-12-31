// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  createStore,
  decodeWindowResources,
  kernelTerminalsResource,
  type ContactBookState,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type RoomSession,
  type RoomState,
} from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { DataProvider } from "./data/data-context.js"
import { MachineServicesContext } from "./data/use-machine-services.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { prototypeStyles } from "./prototype-styles.js"
import { ContactsWindow } from "./programs/contacts/contacts-window.js"
import { FakeContacts } from "./programs/contacts/fake-contacts.testing.js"
import { EnvironmentWindow } from "./environment-window.js"
import { waitForEnvironmentModel } from "./data/use-environment-models.js"
import { keepTerminalScreensOf, keptTerminalScreen, terminalScreenKey } from "./kept-terminal-screens.js"
import { keepTerminalLinksOf, takeTerminalLink } from "./kept-terminal-links.js"
import { prepareMachineTerminal } from "./room-terminal.js"
import { usePreparedWindowData } from "./programs/prepare-window-data.js"
import { waitForRoomReady } from "./room-view-registry.js"

await decodeWindowResources()

const settle = (ms = 10) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

function mutableStore<T>(initial: T) {
  let value = initial
  const listeners = new Set<() => void>()
  return {
    get: () => value,
    subscribe: (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn) } },
    set: (next: T) => { value = next; for (const fn of listeners) fn() },
  }
}

test("Wave 4A: waitForRoomReady resolves immediately when ready, waits for ready transition, and caps cleanly on slow links", async () => {
  const readyState = mutableStore<RoomState>({ phase: "ready" } as RoomState)
  const t0 = performance.now()
  await waitForRoomReady({ state: readyState } as unknown as RoomSession, 160)
  assert.ok(performance.now() - t0 < 40, "already-ready Room resolves without waiting")

  const loadingState = mutableStore<RoomState>({ phase: "loading" } as RoomState)
  const t1 = performance.now()
  setTimeout(() => loadingState.set({ phase: "ready" } as RoomState), 25)
  await waitForRoomReady({ state: loadingState } as unknown as RoomSession, 160)
  const elapsed = performance.now() - t1
  assert.ok(elapsed >= 15 && elapsed < 120, `expected early wakeup on ready transition, got ${elapsed.toFixed(1)}ms`)

  const stuckState = mutableStore<RoomState>({ phase: "loading" } as RoomState)
  const t2 = performance.now()
  await waitForRoomReady({ state: stuckState } as unknown as RoomSession, 40)
  const capped = performance.now() - t2
  assert.ok(capped >= 30 && capped < 150, `expected cap around 40ms, got ${capped.toFixed(1)}ms`)
})

test("Wave 4B: prepareMachineTerminal opens first shell, caches prompt bytes + terminal list, and parks link for MachineTerminal", async () => {
  const kernelId = "k-term" as KernelId
  const data = createDataStore({ principal: "person", persistence: null })
  const openedSummary = {
    terminal_id: "t-1",
    scope: "kernel" as const,
    title: "Terminal 1",
    program: "/bin/bash",
    working_directory: "/home/user",
    cols: 120,
    rows: 32,
    user_interacted: false,
    created_at_ms: 1,
    output_offset: 0,
    dropped_input_bytes: 0,
    host_agent: null,
    status: { state: "running" as const },
    driver: { state: "free" as const },
    opened_by: { kind: "user" as const },
  }
  let stopped = false
  let linkClosed = false
  const fakeClient = {
    send: async (req: Record<string, unknown>) => {
      const box = (req.KernelTerminal ?? req.RoomTerminal) as { readonly operation?: { readonly operation?: string } } | undefined
      const op = box?.operation?.operation
      if (op === "list") return { RoomTerminal: { result: { result: "listed", terminals: [], unavailable: [] } } }
      if (op === "open") return { RoomTerminal: { result: { result: "opened", terminal: openedSummary } } }
      throw new Error(`unexpected req ${JSON.stringify(req)}`)
    },
    followRoomTerminal: (_target: unknown, _id: string, _from: number, handlers: { output: (p: { gap: boolean; data: Uint8Array; nextOffset: number }) => void }) => {
      let endResolve!: () => void
      const ended = new Promise<void>(r => { endResolve = r })
      setTimeout(() => handlers.output({ gap: false, data: new TextEncoder().encode("user@box:~$ "), nextOffset: 12 }), 10)
      return { stop: () => { stopped = true; endResolve() }, ended }
    },
  }
  const host = {
    open: () => ({
      client: Promise.resolve(fakeClient),
      close: async () => { linkClosed = true },
    }),
  } as unknown as RoomBrowserHost
  const releaseLinks = keepTerminalLinksOf(host)
  const releaseScreens = keepTerminalScreensOf(host)
  const navigator = {
    kernels: { get: () => ({ byId: { [kernelId]: { link: { state: "ready", protocol: 1052 } } } }) },
    data,
  } as unknown as Navigator

  try {
    await prepareMachineTerminal(host, navigator, kernelId, 240)
    const listed = data.view(kernelTerminalsResource, kernelId, undefined)
    assert.equal(listed.state, "data")
    assert.equal(listed.data.length, 1)
    assert.equal(listed.data[0]!.terminal_id, "t-1")
    const kept = keptTerminalScreen(host, terminalScreenKey(kernelId, null, "t-1"))
    assert.ok(kept, "first prompt bytes must be cached before Terminal window mounts")
    assert.equal(new TextDecoder().decode(kept.bytes), "user@box:~$ ")
    assert.equal(stopped, true, "follow stream must stop once first output is captured")
    assert.equal(linkClosed, false, "kernel link stays parked for MachineTerminal to take")
    const parked = takeTerminalLink(host, kernelId)
    assert.ok(parked, "link is parked in keptTerminalLinks for immediate reuse")
    parked.close()
  } finally {
    releaseLinks()
    releaseScreens()
  }
})

test("Wave 4B-guards: prepareMachineTerminal cancels late RPCs/streams after maxMs timeout and deduplicates concurrent calls", async () => {
  const kernelId = "k-term-guard" as KernelId
  const data = createDataStore({ principal: "person", persistence: null })
  let listResolves: Array<(v: unknown) => void> = []
  let openCalls = 0
  let followCalls = 0
  let hostOpenCalls = 0
  const fakeClient = {
    send: async (req: Record<string, unknown>) => {
      const box = (req.KernelTerminal ?? req.RoomTerminal) as { readonly operation?: { readonly operation?: string } } | undefined
      const op = box?.operation?.operation
      if (op === "list") return new Promise(resolve => { listResolves.push(resolve) })
      if (op === "open") { openCalls += 1; return { RoomTerminal: { result: { result: "opened", terminal: { terminal_id: "t-late" } } } } }
      throw new Error(`unexpected req ${JSON.stringify(req)}`)
    },
    followRoomTerminal: () => {
      followCalls += 1
      return { stop: () => {}, ended: new Promise<void>(() => {}) }
    },
  }
  const host = {
    open: () => {
      hostOpenCalls += 1
      return { client: Promise.resolve(fakeClient), close: async () => {} }
    },
  } as unknown as RoomBrowserHost
  const releaseLinks = keepTerminalLinksOf(host)
  const releaseScreens = keepTerminalScreensOf(host)
  const navigator = {
    kernels: { get: () => ({ byId: { [kernelId]: { link: { state: "ready", protocol: 1052 } } } }) },
    data,
  } as unknown as Navigator

  try {
    // 1) Concurrent double-click deduplicates to ONE in-flight preparation & ONE host.open lease.
    const p1 = prepareMachineTerminal(host, navigator, kernelId, 30)
    const p2 = prepareMachineTerminal(host, navigator, kernelId, 30)
    assert.ok(p1 !== null && p1 === p2, "concurrent calls share one in-flight preparation")
    await p1
    assert.equal(hostOpenCalls, 1, "only one link lease opened for concurrent clicks")

    // 2) Late list resolution AFTER timeout must NOT open a shell or leak a followRoomTerminal stream.
    for (const resolve of listResolves) resolve({ RoomTerminal: { result: { result: "listed", terminals: [], unavailable: [] } } })
    await new Promise(resolve => setTimeout(resolve, 25))
    assert.equal(openCalls, 0, "timed-out preparation must not call openRoomTerminalRequest after timeout")
    assert.equal(followCalls, 0, "timed-out preparation must not leak followRoomTerminal after timeout")
  } finally {
    releaseLinks()
    releaseScreens()
  }
})

test("Wave 4C: ContactsWindow suppresses 'This phone's address book' notice on non-phone computers and shows it on phones", async t => {
  const kernels = [{
    id: "phone-1" as KernelId,
    name: "Ubuntu Desktop",
    machineName: "ubuntu-box",
    connectivity: { state: "connected", protocol: 1052 },
    projects: [],
  }] as unknown as readonly OutlineKernel[]

  const mountWithPhoneFlag = async (hasPhone: boolean) => {
    const host = document.body.appendChild(document.createElement("div"))
    const root = createRoot(host)
    t.after(() => { act(() => root.unmount()); host.remove() })
    let tell: (feed: { readonly sequence: number; readonly photos: number; readonly book: ContactBookState }) => void = () => {}
    const navigator = {
      openViewLink: () => { throw new Error("uses injected client") },
      watchKernelResource: (_k: unknown, _r: unknown, _p: unknown, _f: unknown, show: typeof tell) => {
        tell = show
        return () => {}
      },
    } as unknown as Pick<Navigator, "openViewLink" | "watchKernelResource">
    const client = new FakeContacts([])
    const services = new Map<KernelId, { readonly phone: boolean }>([[client.kernelId, { phone: hasPhone }]])
    await act(async () => {
      root.render(
        <DataProvider store={createDataStore({ principal: "person", persistence: null })}>
          <MachineServicesContext.Provider value={services}>
            <ContactsWindow navigator={navigator} client={client} initial={kernels[0]!.id} kernels={kernels} />
          </MachineServicesContext.Provider>
        </DataProvider>,
      )
    })
    await settle()
    await act(async () => tell({ sequence: 1, photos: 0, book: { state: "not_taken_over" } }))
    await settle()
    return host
  }

  const desktopHost = await mountWithPhoneFlag(false)
  assert.equal(
    desktopHost.querySelector("[data-contacts-book]"),
    null,
    "non-phone computer must never show 'This phone's address book' notice",
  )
  assert.doesNotMatch(desktopHost.textContent ?? "", /This phone's address book/i)

  const phoneHost = await mountWithPhoneFlag(true)
  assert.ok(
    phoneHost.querySelector("[data-contacts-book='not_taken_over']"),
    "real phone with not_taken_over address book still shows the notice",
  )
})

test("Wave 4C: usePreparedWindowData warms contacts and inline Loading placeholders use 300ms deferred-placeholder-reveal", async t => {
  const asked: string[] = []
  const read = async (feature: string, _nav: Navigator, _data: unknown, kernel: KernelId) => {
    asked.push(`${feature} ${kernel}`)
  }
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  function Shell() {
    usePreparedWindowData({} as Navigator, {} as never, "k-1" as KernelId, false, read as never)
    return <button type="button" data-dock-item="contacts">Contacts</button>
  }
  await act(async () => root.render(<Shell />))
  host.querySelector("button")!.dispatchEvent(new window.Event("pointerover", { bubbles: true }))
  await settle(20)
  assert.ok(asked.includes("contacts k-1"), `expected contacts prewarm on hover, got ${JSON.stringify(asked)}`)

  assert.match(
    prototypeStyles,
    /\.terminal-os \[data-deferred-loading="true"\]\s*\{[^}]*animation:\s*deferred-placeholder-reveal\b[^;]*calc\(var\(--ms\)\s*\*\s*300\)\s+both/,
    "prototype-styles defines shared 300ms deferred reveal for inline Loading text",
  )
  for (const rel of [
    "../../src/terminal-os/programs/contacts/contacts-view.tsx",
    "../../src/terminal-os/programs/messages/messages-window.tsx",
    "../../src/terminal-os/programs/store-window.tsx",
    "../../src/terminal-os/programs/slices-window.tsx",
  ]) {
    const src = readFileSync(new URL(rel, import.meta.url), "utf8")
    assert.match(src, /data-deferred-loading/, `${rel} tags its inline Loading text with data-deferred-loading`)
  }
})

test("Wave 4D: EnvironmentWindow never lies 'not on this machine' while models hydrate and never flashes disabled form while environment is null", async t => {
  const kernelWithProject = {
    id: "k1" as KernelId,
    name: "Box",
    machineName: "box",
    shared: false,
    availability: { listed: true, shown: true, state: "ready" },
    connectivity: { state: "connected", protocol: 1052 },
    projects: [{ id: "p1", name: "project-10", rooms: [] }],
  } as unknown as OutlineKernel
  const kernelWithoutProject = {
    ...kernelWithProject,
    id: "k2" as KernelId,
    projects: [],
  } as unknown as OutlineKernel
  const vaults = {
    vaultForKernel: () => ({
      state: { get: () => ({ phase: "unlocked", entries: [], unlockRequest: null }), subscribe: () => () => {} },
      retain() {},
      release() {},
    }),
  } as unknown as Parameters<typeof EnvironmentWindow>[0]["vaults"]
  const navigator = {
    rooms: { get: () => ({}), subscribe: () => () => {} },
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
  } as unknown as Parameters<typeof EnvironmentWindow>[0]["navigator"]

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  // 1) Frame 1 while models Map is still empty, but selected kernel DOES have project p1: must show LoadingMark, never "is not on this machine".
  await act(async () => {
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: kernelWithProject, select() {}, handset: null }}>
        <EnvironmentWindow
          navigator={navigator}
          models={new Map()}
          vaults={vaults}
          kernels={[kernelWithProject]}
          machine={kernelWithProject}
          kernelId={kernelWithProject.id}
          projectId="p1"
          title="project-10 Environment"
        />
      </SelectedMachineContext.Provider>,
    )
  })
  assert.equal(host.querySelector("[data-environment-absent]"), null, "must not lie 'is not on this machine' when selected kernel owns projectId")
  assert.ok(host.querySelector("[data-loading-mark]"), "shows quiet deferred LoadingMark while model hydrates")

  // 2) Model exists, but environment === null (initial read in flight): must show LoadingMark, never fake Setup/Variables form.
  const pendingModel = {
    state: createStore({ environment: null, operation: null, transfer: null, draft: null, starting: [] }),
    refresh: async () => {},
    saveText: async () => ({ ok: true }),
    runSetup: async () => ({ ok: true }),
    stop: async () => ({ ok: true }),
    importEntries: async () => ({ ok: true }),
    draftWithAgent: async () => ({ ok: true }),
    checkWithAgent: async () => ({ ok: true }),
    addSecret: async () => ({ ok: true }),
    addSecretFromVault: async () => ({ ok: true }),
    removeSecret: async () => ({ ok: true }),
    addFile: async () => ({ ok: true }),
    removeFile: async () => ({ ok: true }),
    removeMcp: async () => ({ ok: true }),
    removeSkill: async () => ({ ok: true }),
    resolveProposal: async () => ({ ok: true }),
    vaultEntriesFor: async () => [],
  }
  await act(async () => {
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: kernelWithProject, select() {}, handset: null }}>
        <EnvironmentWindow
          navigator={navigator}
          models={new Map([[kernelWithProject.id, pendingModel as never]])}
          vaults={vaults}
          kernels={[kernelWithProject]}
          machine={kernelWithProject}
          kernelId={kernelWithProject.id}
          projectId="p1"
          title="project-10 Environment"
        />
      </SelectedMachineContext.Provider>,
    )
  })
  assert.equal(host.querySelector(".vault-credentials-page"), null, "must not flash disabled Setup/Variables form while environment is null")
  assert.ok(host.querySelector("[data-loading-mark]"), "shows quiet deferred LoadingMark while environment loads")

  // 3) Selected machine genuinely does NOT have project p1: still says "is not on this machine".
  await act(async () => {
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: kernelWithoutProject, select() {}, handset: null }}>
        <EnvironmentWindow
          navigator={navigator}
          models={new Map()}
          vaults={vaults}
          kernels={[kernelWithoutProject]}
          machine={kernelWithoutProject}
          kernelId={kernelWithProject.id}
          projectId="p1"
          title="project-10 Environment"
        />
      </SelectedMachineContext.Provider>,
    )
  })
  assert.ok(host.querySelector("[data-environment-absent]"), "shows absent notice when selected machine genuinely lacks projectId")
})

test("Wave 4E: waitForEnvironmentModel returns null when ready, wakes immediately on load, and caps at maxMs", async () => {
  // 1) Already loaded -> synchronous null (0ms open).
  const readyState = mutableStore({ environment: { exists: false } })
  assert.equal(waitForEnvironmentModel({ state: readyState } as never, 300), null)

  // 2) Loading -> wakes as soon as environment arrives.
  const loadingState = mutableStore<{ environment: unknown }>({ environment: null })
  const t0 = performance.now()
  setTimeout(() => loadingState.set({ environment: { exists: false } }), 25)
  const p1 = waitForEnvironmentModel({ state: loadingState } as never, 300)
  assert.ok(p1 !== null, "returns a promise while environment is null")
  await p1
  const elapsed = performance.now() - t0
  assert.ok(elapsed >= 15 && elapsed < 150, `expected early wakeup on environment load, got ${elapsed.toFixed(1)}ms`)

  // 3) Stuck -> caps at maxMs cleanly.
  const stuckState = mutableStore<{ environment: unknown }>({ environment: null })
  const t1 = performance.now()
  await waitForEnvironmentModel({ state: stuckState } as never, 40)
  const capped = performance.now() - t1
  assert.ok(capped >= 30 && capped < 150, `expected cap around 40ms, got ${capped.toFixed(1)}ms`)
})
