// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { kernelsResource, launchCatalogResource, roomListResource, roomViewResource } from "../data/resources.js"
import { createDataStore } from "../data/store.js"
import { memoryPersistence, rememberedStore } from "../data/test-support.js"
import { recordedKernelReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { clearProviderRegistry, providerFamilyName, registeredProviders } from "../launch/provider-catalog.js"
import { launchOf } from "./launch-store.js"
import { roomsOf } from "./rooms-store.js"
import { kernelConnectivity } from "./kernels-store.js"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, reply, settle, snapshot } from "./test-support.js"

const open = (entries = [entry("a", { displayName: "Studio" })], data = createDataStore({ principal: "p", persistence: null })) => {
  const directory = new FakeDirectory()
  directory.entries = entries
  const links = new Map<string, FakeLink>()
  const timers = manualTimers()
  const navigator = startNavigator({ directory, data, now: () => 1_000, schedule: timers.schedule, openKernelLink: id => { const link = new FakeLink(id); link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([{ id: "room-1", alias: "One" }, { id: "room-2", alias: "Two" }])) : {}; links.set(id, link); return link } })
  return { navigator, data, directory, links }
}

test("dp-S2 the Cloud directory and each kernel's Room list are remembered as they arrive", async () => {
  const { navigator, data, links } = open()
  await settle()
  const kernels = data.view(kernelsResource, null, undefined)
  assert.ok(kernels.state === "data" && kernels.data.length === 1 && kernels.data[0]!.displayName === "Studio", "the directory read is the `kernels` record")
  assert.equal(data.view(roomListResource, kernelId("a"), undefined).state, "never-loaded", "nothing is remembered of a Room list that was not read yet")
  links.get("a")!.setStatus({ state: "ready", protocol: 1000 })
  await settle()
  const list = data.view(roomListResource, kernelId("a"), undefined)
  assert.ok(list.state === "data" && list.data.sessions.length === 2, "the kernel's answer is the `room_list` record")
  await navigator.close()
})

test("dp-S2 a new page starts from the remembered kernels and Room lists, before anything answers", async () => {
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio" }, snapshot: snapshot([{ id: "room-1", alias: "One" }, { id: "room-2", alias: "Two" }]), confirmedAt: 1_000 }])
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { displayName: "Studio" })]
  const navigator = startNavigator({ directory, data, now: () => 1_000, openKernelLink: id => new FakeLink(id) })
  assert.equal(kernelConnectivity(navigator.kernels.get().byId.a!).state, "unknown", "remembered, not offline and not yet tried")
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("a")).rooms.length, 2, "the Rooms are in the first state")
  await navigator.close()
})

test("dp-S2 a kernel Cloud stops listing loses its remembered kernel entry and Room list", async () => {
  const { navigator, data, directory, links } = open([entry("a", { displayName: "Studio" }), entry("b", { displayName: "Attic" })])
  await settle()
  for (const link of links.values()) link.setStatus({ state: "ready", protocol: 1000 })
  await settle()
  assert.equal(data.view(roomListResource, kernelId("b"), undefined).state, "data")
  directory.entries = [entry("a", { displayName: "Studio" })]
  directory.changed()
  await settle()
  const kernels = data.view(kernelsResource, null, undefined)
  assert.ok(kernels.state === "data" && kernels.data.map(item => item.kernelId).join() === "a")
  assert.equal(data.view(roomListResource, kernelId("b"), undefined).state, "never-loaded")
  assert.equal(data.view(roomListResource, kernelId("a"), undefined).state, "data")
  await navigator.close()
})

test("dp-S2 a Room opens on the view the layer remembers, and a Room the kernel removed is forgotten", async () => {
  const { navigator, data } = open()
  await settle()
  const turn = { turn_id: "t1", started_at_ms: 1, user_prompt: { text: "hello" }, entries: [], blobs: [] }
  const view = { title: "Remembered", agents: [{ id: "agent-1", name: "one", provider: "codex", model: "m", unread: false, status: "idle", banners: [] }], transcripts: { "agent-1": { turns: [turn], cursor: null, paging: false, revision: "r1", blobs: {}, blobErrors: {}, loadingBlobs: [], error: null } } }
  data.put(roomViewResource, kernelId("a"), { roomId: "room-1" }, view as never)
  const room = navigator.openRoom(kernelId("a"), "room-1")
  const shown = room.state.get()
  assert.equal(shown.title, "Remembered", "the first state is the remembered view")
  assert.equal(shown.transcripts["agent-1"]!.turns.length, 1, "with its transcript, before the kernel has answered")
  await room.close()
  await navigator.close()
})

test("dp-S2 a Room view that changes many times is remembered once per gap, and once more when the window closes", async () => {
  const real = createDataStore({ principal: "p", persistence: null })
  const written: string[] = []
  const data = { ...real, put: ((resource: { name: string }, ...rest: unknown[]) => { if (resource.name === "room.view") written.push((rest[2] as { title: string }).title); return (real.put as (...args: unknown[]) => void)(resource, ...rest) }) as typeof real.put }
  const directory = new FakeDirectory()
  directory.entries = [entry("a")]
  const timers = manualTimers()
  const link = new FakeLink(kernelId("a"))
  link.statusValue = { state: "ready", protocol: 1013 }
  link.answer = request => {
    if ("GetRoomListSnapshot" in request) return reply(snapshot([{ id: "room-1", alias: "Room" }]))
    if ("AttachSessionView" in request) return {
      SessionViewAttached: {
        attachment: { id: "attachment", session_id: "room-1" },
        state: { SessionState: { session: { id: "room-1", alias: "Room", agents: [] }, agent_activity: {} } },
        history: { SessionHistoryOutline: { agents: [] } },
      },
    }
    return {}
  }
  const navigator = startNavigator({ directory, data, now: () => 1_000, schedule: timers.schedule, openKernelLink: () => link })
  await settle()
  const room = navigator.openRoom(kernelId("a"), "room-1")
  await settle()
  assert.ok(room.knownSessionState(), "the kernel has delivered this Room's state")
  const change = (title: string) => room.state.update(state => ({ ...state, title }))
  for (const title of ["one", "two", "three"]) change(title)
  assert.deepEqual(written, [], "nothing is written while the gap runs")
  timers.fire()
  assert.deepEqual(written, ["three"], "the newest view, once")
  change("four")
  await room.close()
  assert.deepEqual(written, ["three", "four"], "and once more at close")
  await navigator.close()
})

test("dp-S2 r2 a person switch empties the Navigator's projections, closes its Rooms and connections, and no record of the first person is drawn again", async () => {
  // The last page remembered person p ("A"); Cloud, once it answers, names person q ("B").
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio of A" }, snapshot: snapshot([{ id: "room-a", alias: "Room of A", agents: [{ id: "agent-a", alias: "Agent of A" }] }]), confirmedAt: 1_000, launch: { defaults: { provider: "provider-of-a", model: "m", effort: "low" } } }])
  const view = { title: "Remembered Room of A", agents: [{ id: "agent-a", name: "Agent of A", provider: "codex", model: "m", unread: false, status: "idle", banners: [] }], transcripts: {} }
  data.put(roomViewResource, kernelId("a"), { roomId: "room-a" }, view as never)
  const directory = new FakeDirectory()
  directory.entries = [entry("b", { displayName: "Studio of B" })]
  let releaseDirectory!: () => void
  const gate = new Promise<void>(resolve => { releaseDirectory = resolve })
  directory.list = async () => { await gate; return directory.entries }
  const links = new Map<string, FakeLink>()
  const navigator = startNavigator({ directory, data, now: () => 1_000, openKernelLink: id => { const link = new FakeLink(id); links.set(id, link); link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([{ id: "room-b", alias: "Room of B" }])) : {}; return link } })
  assert.match(JSON.stringify([navigator.kernels.get(), navigator.rooms.get(), navigator.agents.get(), navigator.launch.get()]), /Studio of A/, "the remembered person is drawn first")
  const room = navigator.openRoom(kernelId("a"), "room-a")
  assert.equal(room.state.get().title, "Remembered Room of A")
  const removed: string[] = []
  navigator.onRoomRemoved((kernel, roomId) => { removed.push(`${kernel}/${roomId}`) })
  const drawn: string[] = []
  const record = (label: string) => () => { drawn.push(`${label}:${JSON.stringify([navigator.kernels.get(), navigator.rooms.get(), navigator.agents.get(), navigator.launch.get()])}`) }
  const stops = [navigator.kernels, navigator.rooms, navigator.agents, navigator.launch].map((store, index) => store.subscribe(record(String(index))))
  const roomStates: string[] = []
  const stopRoom = room.state.subscribe(() => { roomStates.push(JSON.stringify(room.state.get())) })

  await data.settlePrincipal("q")
  const afterSettle = drawn.length
  const stale = /Studio of A|Room of A|Agent of A|provider-of-a|room-a|agent-a/
  assert.equal(navigator.kernels.get().order.length, 0, "no kernel of A while the directory of B is awaited")
  assert.ok(!stale.test(JSON.stringify([navigator.kernels.get(), navigator.rooms.get(), navigator.agents.get(), navigator.launch.get()])), "the Sidebar and New room projections hold nothing of A")
  assert.deepEqual(removed, ["a/room-a"], "the window of A's Room is told to go")
  assert.ok(!stale.test(roomStates.join("")), "the open Room session redraws nothing of A")
  assert.ok(links.get("a")?.closed ?? true, "A's connection is closed")

  releaseDirectory()
  await settle()
  links.get("b")?.setStatus({ state: "ready", protocol: 1000 })
  await settle()
  assert.deepEqual(navigator.kernels.get().order, ["b"])
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("b")).rooms[0]?.id, "room-b")
  assert.ok(!drawn.slice(afterSettle).some(frame => stale.test(frame)), "no record of A was ever drawn after B settled")
  const kernelsView = data.view(kernelsResource, null, undefined)
  assert.ok(kernelsView.state === "data" && kernelsView.data.every(item => item.kernelId === "b"), "the layer holds only B's kernels")
  assert.equal(data.view(roomViewResource, kernelId("a"), { roomId: "room-a" }).state, "never-loaded", "closing A's Room did not save its view for B")
  for (const stop of stops) stop()
  stopRoom()
  await navigator.close()
})

test("dp-S2 r2 sign-out empties the Navigator the same way", async () => {
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio of A" }, snapshot: snapshot([{ id: "room-a", alias: "Room of A" }]), confirmedAt: 1_000 }])
  const directory = new FakeDirectory()
  let reads = 0
  directory.entries = [entry("a", { displayName: "Studio of A" })]
  directory.list = async () => { reads++; return directory.entries }
  const navigator = startNavigator({ directory, data, now: () => 1_000, openKernelLink: id => new FakeLink(id) })
  await settle()
  assert.equal(navigator.kernels.get().order.length, 1)
  assert.equal(reads, 1)
  await data.purge()
  await settle()
  assert.equal(reads, 1, "nothing asks Cloud after sign-out: a request would bring back the session that is being closed")
  assert.equal(navigator.kernels.get().order.length, 0)
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("a")).rooms.length, 0)
  await navigator.close()
})

/** A directory whose every read is answered by hand, in any order. */
const heldDirectory = () => {
  const directory = new FakeDirectory()
  const reads: { readonly answer: (entries: ReturnType<typeof entry>[]) => void; readonly fail: (error: Error) => void }[] = []
  directory.list = () => new Promise((resolve, reject) => { reads.push({ answer: resolve as never, fail: reject }) })
  return { directory, reads }
}
const everythingOfA = /Studio of A|Room of A|room-a|"a"/

test("dp-S2 r3 a directory answer awaited before a person switch brings nothing of the first person back", async () => {
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio of A" }, snapshot: snapshot([{ id: "room-a", alias: "Room of A" }]), confirmedAt: 1_000 }])
  const { directory, reads } = heldDirectory()
  const links = new Map<string, FakeLink>()
  let opened = 0
  const navigator = startNavigator({ directory, data, now: () => 1_000, openKernelLink: id => { opened++; const link = new FakeLink(id); links.set(id, link); link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([{ id: `room-of-${id}`, alias: `Room of ${id}` }])) : {}; return link } })
  assert.equal(reads.length, 1, "A's directory read is awaited")
  await data.settlePrincipal("q")
  assert.equal(reads.length, 1, "B's read starts only once A's answer is settled")
  const openedBefore = opened
  reads[0]!.answer([entry("a", { displayName: "Studio of A" })])
  await settle()
  assert.equal(reads.length, 2, "A's answer is dropped and the directory is read again for B")
  assert.equal(navigator.kernels.get().order.length, 0, "A's kernels do not return to the Sidebar")
  assert.equal(opened, openedBefore, "no connection is opened for A")
  const kernelRecords = data.view(kernelsResource, null, undefined)
  assert.ok(kernelRecords.state !== "data", "nothing of A is written under B")
  reads[1]!.answer([entry("b", { displayName: "Studio of B" })])
  await settle()
  assert.deepEqual(navigator.kernels.get().order, ["b"])
  assert.ok(!everythingOfA.test(JSON.stringify([navigator.kernels.get(), navigator.rooms.get(), data.view(kernelsResource, null, undefined)])))
  await navigator.close()
})

test("dp-S2 r3 a directory failure awaited before a person switch does not mark B's directory failed or retry for A", async () => {
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio of A" }, confirmedAt: 1_000 }])
  const { directory, reads } = heldDirectory()
  const timers = manualTimers()
  const navigator = startNavigator({ directory, data, now: () => 1_000, schedule: timers.schedule, openKernelLink: id => new FakeLink(id) })
  await data.settlePrincipal("q")
  reads[0]!.fail(new Error("A's read failed"))
  await settle()
  assert.equal(reads.length, 2, "B's directory is read at once, not after a pause")
  assert.deepEqual(navigator.directoryPhase.get(), { state: "loading" }, "A's failure is not B's")
  await navigator.close()
})

test("dp-S2 r3 a directory answer awaited before a sign-out brings nothing back and reads nothing more", async () => {
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio of A" }, snapshot: snapshot([{ id: "room-a", alias: "Room of A" }]), confirmedAt: 1_000 }])
  const { directory, reads } = heldDirectory()
  let opened = 0
  const navigator = startNavigator({ directory, data, now: () => 1_000, openKernelLink: id => { opened++; return new FakeLink(id) } })
  await data.purge()
  const openedBefore = opened
  directory.changed()
  assert.equal(reads.length, 1, "a directory change during the wait asks nothing either")
  reads[0]!.answer([entry("a", { displayName: "Studio of A" })])
  await settle()
  assert.equal(reads.length, 1, "no follow-up read after sign-out")
  assert.equal(navigator.kernels.get().order.length, 0, "A's kernels do not return to the Sidebar")
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("a")).rooms.length, 0)
  assert.equal(opened, openedBefore, "no connection reopens")
  assert.ok(data.view(kernelsResource, null, undefined).state !== "data", "the purged store takes no write, and no projection keeps what was answered")
  assert.deepEqual(navigator.directoryPhase.get(), { state: "loading" })
  await navigator.close()
})

test("dp-S2 r3 a directory change after a sign-out starts no read", async () => {
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio of A" }, confirmedAt: 1_000 }])
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { displayName: "Studio of A" })]
  let reads = 0
  directory.list = async () => { reads++; return directory.entries }
  const timers = manualTimers()
  const navigator = startNavigator({ directory, data, now: () => 1_000, schedule: timers.schedule, openKernelLink: id => new FakeLink(id) })
  await settle()
  await data.purge()
  const before = reads
  directory.changed()
  timers.fire()
  await settle()
  assert.equal(reads, before, "neither the change nor a pending retry reads the directory")
  assert.equal(navigator.kernels.get().order.length, 0)
  await navigator.close()
})

test("dp-S2 r4 a person confirmed after a sign-out purge gets their kernels on the next directory change", async () => {
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio of A" }, confirmedAt: 1_000 }])
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { displayName: "Studio of A" })]
  let reads = 0
  directory.list = async () => { reads++; return directory.entries }
  const navigator = startNavigator({ directory, data, now: () => 1_000, openKernelLink: id => new FakeLink(id) })
  await settle()
  await data.purge()
  assert.equal(navigator.kernels.get().order.length, 0)
  await data.settlePrincipal("q")
  directory.entries = [entry("b", { displayName: "Studio of Q" })]
  directory.changed()
  await settle()
  assert.ok(reads >= 2, "the directory is read for the confirmed person")
  assert.deepEqual(navigator.kernels.get().order, ["b"], "the new owner's kernels appear without a reload")
  await navigator.close()
})

test("dp-S2 r4 an answer asked for before the purge is still dropped when a person is confirmed after it", async () => {
  const data = rememberedStore([{ kernel: { kernelId: "a", displayName: "Studio of A" }, confirmedAt: 1_000 }])
  const { directory, reads } = heldDirectory()
  let opened = 0
  const navigator = startNavigator({ directory, data, now: () => 1_000, openKernelLink: id => { opened++; return new FakeLink(id) } })
  await data.purge()
  await data.settlePrincipal("q")
  assert.equal(reads.length, 1, "the confirmed person's read starts only once the old answer is settled")
  const openedBefore = opened
  reads[0]!.answer([entry("a", { displayName: "Studio of A" })])
  await settle()
  assert.equal(reads.length, 2, "the old answer is dropped and the directory is read again")
  assert.equal(navigator.kernels.get().order.length, 0, "nothing of the first person returns")
  assert.equal(opened, openedBefore)
  assert.ok(data.view(kernelsResource, null, undefined).state !== "data")
  reads[1]!.answer([entry("b", { displayName: "Studio of Q" })])
  await settle()
  assert.deepEqual(navigator.kernels.get().order, ["b"])
  await navigator.close()
})

test("reloaded cached LaunchCatalog restores the provider registry before the kernel answers and survives unchanged snapshots", async (t) => {
  t.after(() => clearProviderRegistry())
  clearProviderRegistry()
  const disk = memoryPersistence()
  const revisions = { provider_accounts: "acc-1", provider_catalog: "cat-1", provider_commands: "cmd-1", terminal_commands: "term-1" }
  const firstData = createDataStore({ principal: "p", persistence: disk.persistence })
  const firstDirectory = new FakeDirectory()
  firstDirectory.entries = [entry("a", { displayName: "Studio" })]
  let firstLink!: FakeLink
  const firstNavigator = startNavigator({
    directory: firstDirectory,
    data: firstData,
    now: () => 1_000,
    openKernelLink: id => {
      firstLink = new FakeLink(id)
      firstLink.answer = request => {
        if ("GetRoomListSnapshot" in request) return reply(snapshot([]))
        if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
        if ("GetClientCatalogSnapshot" in request) {
          return {
            ClientCatalogSnapshot: {
              snapshot: {
                revisions,
                provider_catalog: { all: [], connected: ["claude-p"], default: {} },
                provider_accounts: [],
                provider_commands: recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs,
                terminal_commands: { nodes: [] },
              },
            },
          }
        }
        return {}
      }
      return firstLink
    },
  })
  await settle()
  firstLink.setStatus({ state: "ready", protocol: 1029 })
  firstNavigator.warmLaunch(kernelId("a"))
  await settle()
  assert.deepEqual(registeredProviders().map(p => p.id), ["antigravity", "claude", "codex", "opencode"])
  await firstData.flush()
  await firstNavigator.close()

  // Simulate a page reload: fresh JS runtime with empty in-memory provider registry.
  clearProviderRegistry()
  assert.deepEqual(registeredProviders(), [])

  const remembered = await disk.persistence.readAll("p")
  const secondData = createDataStore({ principal: "p", persistence: disk.persistence, remembered })
  const secondDirectory = new FakeDirectory()
  secondDirectory.entries = [entry("a", { displayName: "Studio" })]
  let secondLink!: FakeLink
  const seenKnown: unknown[] = []
  const secondNavigator = startNavigator({
    directory: secondDirectory,
    data: secondData,
    now: () => 2_000,
    openKernelLink: id => {
      secondLink = new FakeLink(id)
      secondLink.answer = request => {
        if ("GetRoomListSnapshot" in request) return reply(snapshot([]))
        if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
        if ("GetClientCatalogSnapshot" in request) {
          const known = (request.GetClientCatalogSnapshot as { known: typeof revisions | null }).known
          seenKnown.push(known)
          // Kernel omits unchanged sections when known revisions match.
          return {
            ClientCatalogSnapshot: {
              snapshot: {
                revisions,
                ...(known?.provider_catalog === revisions.provider_catalog ? {} : { provider_catalog: { all: [], connected: ["claude-p"], default: {} } }),
                ...(known?.provider_accounts === revisions.provider_accounts ? {} : { provider_accounts: [] }),
                ...(known?.provider_commands === revisions.provider_commands ? {} : { provider_commands: recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs }),
              },
            },
          }
        }
        return {}
      }
      return secondLink
    },
  })

  // Before the kernel connects, the cached LaunchCatalog already restored the registry.
  assert.deepEqual(registeredProviders().map(p => p.id), ["antigravity", "claude", "codex", "opencode"])
  assert.equal(providerFamilyName("claude"), "Claude")

  await settle()
  secondLink.setStatus({ state: "ready", protocol: 1029 })
  secondNavigator.warmLaunch(kernelId("a"))
  await settle()
  assert.deepEqual(seenKnown[0], revisions, "reloaded tab already holds the registry so known.provider_commands stays intact")
  assert.deepEqual(registeredProviders().map(p => p.id), ["antigravity", "claude", "codex", "opencode"])
  await secondNavigator.close()
})

test("old schema 1 cached launch.catalog without providers is dropped on reload and refetched from the kernel", async (t) => {
  t.after(() => clearProviderRegistry())
  clearProviderRegistry()
  const revisions = { provider_accounts: "acc-1", provider_catalog: "cat-1", provider_commands: "cmd-1", terminal_commands: "term-1" }
  const oldRecord = {
    principal: "p",
    kernel: "a",
    resource: "launch.catalog",
    params: "",
    data: { catalog: { catalog: { all: [], connected: [], default: {} }, accounts: [], revisions } },
    revision: null,
    fetchedAt: 1,
    confirmedAt: 1,
    schema: 1,
  }
  const data = createDataStore({ principal: "p", persistence: null, remembered: [oldRecord] })
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { displayName: "Studio" })]
  let link!: FakeLink
  const seenKnown: unknown[] = []
  const navigator = startNavigator({
    directory,
    data,
    now: () => 2_000,
    openKernelLink: id => {
      link = new FakeLink(id)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) return reply(snapshot([]))
        if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
        if ("GetClientCatalogSnapshot" in request) {
          seenKnown.push((request.GetClientCatalogSnapshot as { known: unknown }).known)
          return {
            ClientCatalogSnapshot: {
              snapshot: {
                revisions,
                provider_catalog: { all: [], connected: ["claude-p"], default: {} },
                provider_accounts: [],
                provider_commands: recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs,
                terminal_commands: { nodes: [] },
              },
            },
          }
        }
        return {}
      }
      return link
    },
  })
  await settle()
  link.setStatus({ state: "ready", protocol: 1029 })
  navigator.warmLaunch(kernelId("a"))
  await settle()
  assert.equal(seenKnown[0], null, "old schema 1 record was ignored so the full catalog is refetched")
  assert.deepEqual(registeredProviders().map(p => p.id), ["antigravity", "claude", "codex", "opencode"])
  await navigator.close()
})

test("row 1001 P1: a cached kernel without providers still refetches provider_commands even after another kernel populated derived entries", async (t) => {
  t.after(() => clearProviderRegistry())
  clearProviderRegistry()
  const revA = { provider_accounts: "acc-a", provider_catalog: "cat-a", provider_commands: "cmd-a", terminal_commands: "term-a" }
  const revB = { provider_accounts: "acc-b", provider_catalog: "cat-b", provider_commands: "cmd-b", terminal_commands: "term-b" }
  const cachedBWithoutProviders = {
    principal: "p",
    kernel: "b",
    resource: "launch.catalog",
    params: "",
    data: {
      catalog: {
        catalog: {
          all: [{ id: "claude-p", name: "Claude -p", models: { "claude-sonnet-5-5": { id: "claude-sonnet-5-5", name: "Sonnet", status: "active", variants: { high: {} } } } }],
          connected: ["claude-p"],
          default: { "claude-p": "claude-sonnet-5-5" },
        },
        accounts: [],
        revisions: revB,
      },
    },
    revision: null,
    fetchedAt: 1,
    confirmedAt: 1,
    schema: 2,
  }
  const data = createDataStore({ principal: "p", persistence: null, remembered: [cachedBWithoutProviders] })
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { displayName: "Empty L18.3" }), entry("b", { displayName: "Cached Pre-PR" })]
  const links = new Map<string, FakeLink>()
  const seenKnownB: unknown[] = []
  const navigator = startNavigator({
    directory,
    data,
    now: () => 2_000,
    openKernelLink: id => {
      const link = new FakeLink(id)
      links.set(id, link)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) return reply(snapshot([]))
        if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
        if ("GetClientCatalogSnapshot" in request) {
          const known = (request.GetClientCatalogSnapshot as { known: typeof revB | null }).known
          if (id === "a") {
            return {
              ClientCatalogSnapshot: {
                snapshot: {
                  revisions: revA,
                  provider_catalog: { all: [], connected: [], default: {} },
                  provider_accounts: [],
                  provider_commands: { claude: { provider: "claude", source: "shipped", discovery: "none", commands: [] } },
                  terminal_commands: { nodes: [] },
                },
              },
            }
          }
          seenKnownB.push(known)
          return {
            ClientCatalogSnapshot: {
              snapshot: {
                revisions: revB,
                ...(known?.provider_commands === revB.provider_commands ? {} : { provider_commands: recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs }),
              },
            },
          }
        }
        return {}
      }
      return link
    },
  })
  await settle()
  // Kernel A (degraded L18.3) replies first and populates global registry with derived claude -> [claude].
  links.get("a")!.setStatus({ state: "ready", protocol: 1025 })
  navigator.warmLaunch(kernelId("a"))
  await settle()
  // Kernel B (cached schema 2 without providers) connects second: must still clear known.provider_commands so its authoritative registry loads.
  links.get("b")!.setStatus({ state: "ready", protocol: 1029 })
  navigator.warmLaunch(kernelId("b"))
  await settle()
  assert.deepEqual(seenKnownB[0], { ...revB, provider_commands: "" })
  // The web takes Claude's backends from the provider_commands the kernel sent (the recorded ones), which replace A's fallback.
  assert.deepEqual(
    registeredProviders().find(p => p.id === "claude")?.backends.map(b => b.id),
    recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs.claude.backends.map((b: { id: string }) => b.id),
  )
  await navigator.close()
})

test("row 1107: suggested Room names persist in launch.catalog across reload, clear on create or collision, and stay fenced on sign-out", async () => {
  const disk = memoryPersistence()
  const firstData = createDataStore({ principal: "p", persistence: disk.persistence })
  const firstDirectory = new FakeDirectory()
  firstDirectory.entries = [entry("a", { displayName: "Studio" })]
  let firstLink!: FakeLink
  const firstNavigator = startNavigator({
    directory: firstDirectory,
    data: firstData,
    now: () => 1_000,
    openKernelLink: id => {
      firstLink = new FakeLink(id)
      firstLink.answer = request => {
        if ("GetRoomListSnapshot" in request) return reply(snapshot([{ id: "room-1", alias: "One" }]))
        if ("SuggestSessionAlias" in request) return { SessionAliasSuggested: { alias: "studio-2" } }
        return {}
      }
      return firstLink
    },
  })
  await settle()
  firstLink.setStatus({ state: "ready", protocol: 1029 })
  await settle()
  assert.equal(await firstNavigator.prompts.roomName(kernelId("a"), "/work/studio"), "studio-2")
  assert.equal(launchOf(firstNavigator.launch.get(), kernelId("a")).roomNames?.["/work/studio"], "studio-2")
  await firstData.flush()
  await firstNavigator.close()

  // Reload: remembered suggested Room name is available before the kernel connects.
  const remembered = await disk.persistence.readAll("p")
  const secondData = createDataStore({ principal: "p", persistence: disk.persistence, remembered })
  const secondDirectory = new FakeDirectory()
  secondDirectory.entries = [entry("a", { displayName: "Studio" })]
  let secondLink!: FakeLink
  let resolveLateRoomName!: (value: unknown) => void
  const secondNavigator = startNavigator({
    directory: secondDirectory,
    data: secondData,
    now: () => 60_000,
    openKernelLink: id => {
      secondLink = new FakeLink(id)
      secondLink.answer = request => {
        if ("GetRoomListSnapshot" in request) return reply({ ...snapshot([{ id: "room-1", alias: "One" }, { id: "room-2", alias: "studio-2" }]), inventory_version: "v2" })
        if ("SuggestSessionAlias" in request) return new Promise(resolve => { resolveLateRoomName = resolve })
        if ("CreateSession" in request) return { SessionCreated: { session: { id: "room-3", alias: "studio-3" }, agent: { id: "agent-1" } } }
        return {}
      }
      return secondLink
    },
  })
  assert.equal(launchOf(secondNavigator.launch.get(), kernelId("a")).roomNames?.["/work/studio"], "studio-2", "remembered room name is ready before connect")

  // Room list update arriving with studio-2 already taken drops the stale remembered suggestion.
  await settle()
  secondLink.setStatus({ state: "ready", protocol: 1029 })
  await settle()
  secondLink.emit({
    event: "room_list_rows_changed",
    sessions: [{ id: "room-2", alias: "studio-2", project_id: "p1", repository_state: null, status: "Active", last_activity_at_ms: 2, workflows: [], agents: [] }],
  } as never)
  await settle()
  assert.equal(launchOf(secondNavigator.launch.get(), kernelId("a")).roomNames?.["/work/studio"], undefined, "collision in room_list clears the stale suggestion")

  // Creating a Room in a workspace clears any remembered suggestion for that workspace.
  const third = secondNavigator.prompts.roomName(kernelId("a"), "/work/other")
  await settle()
  resolveLateRoomName({ SessionAliasSuggested: { alias: "other-1" } })
  assert.equal(await third, "other-1")
  assert.equal(launchOf(secondNavigator.launch.get(), kernelId("a")).roomNames?.["/work/other"], "other-1")
  await secondNavigator.prompts.createRoom(kernelId("a"), {
    alias: "", agentName: "", provider: "codex", accountProfile: "default", model: "gpt-0-example", effort: "high", mode: "build", permission: "yolo",
    workspaceId: "/work/other", project: { kind: "default" }, worktree: { kind: "existing", path: "/work/other" },
  })
  assert.equal(launchOf(secondNavigator.launch.get(), kernelId("a")).roomNames?.["/work/other"], undefined, "createRoom clears the workspace suggestion")

  // A late roomName response resolving after sign-out must not repopulate launch.catalog.
  const late = secondNavigator.prompts.roomName(kernelId("a"), "/work/studio")
  await settle()
  await secondData.settlePrincipal(null)
  resolveLateRoomName({ SessionAliasSuggested: { alias: "studio-3" } })
  await late
  assert.equal(launchOf(secondNavigator.launch.get(), kernelId("a")).roomNames?.["/work/studio"], undefined)
  assert.equal(secondData.view(launchCatalogResource, kernelId("a"), undefined).state, "never-loaded")
  await secondNavigator.close()
})
