// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, deviceLockResource, type DeviceLockState, type KernelId, type KernelLink, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { RoomExtensions } from "./room-extensions.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
const kernelId = "k1" as KernelId

const flush = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

async function mountExtensions(
  t: TestContext,
  options: {
    readonly refuse?: (requestName: string, call: number) => Error | null
    readonly fixedAgent?: boolean
    readonly agentId?: string | null
  } = {},
) {
  const calls: string[] = []
  let refuse = options.refuse ?? (() => null)
  const answers: Record<string, unknown> = {
    GetRoomListSnapshot: {
      RoomListSnapshot: {
        snapshot: {
          schema_version: 14,
          inventory_version: "v",
          structural_version: "s",
          activity_revision: "a",
          sessions: [{
            id: "room-1",
            status: "Active",
            directory: "/work",
            agents: [
              { id: "a1", alias: "agent-1", extension_grants: [{ kind: "mcp", name: "search" }] },
              { id: "a2", alias: "Writer", extension_grants: [] },
            ],
          }],
        },
      },
    },
    ListMcpServers: { McpServersListed: { mcps: [{ name: "search", description: "Web search" }, { name: "mail", description: "Mail access" }] } },
    ListScripts: { ScriptsListed: { scripts: [] } },
    ListConnectors: { ConnectorsListed: { connectors: [] } },
    ListEnvironments: { EnvironmentsListed: { environments: [] } },
    ListCredentials: { CredentialsListed: { credentials: [] } },
  }
  const link = {
    kernelId,
    status: () => ({ state: "ready" }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchResources: async () => {},
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async <T,>(request: unknown): Promise<T> => {
      const name = typeof request === "string" ? request : Object.keys(request as object)[0]!
      calls.push(name)
      const refusal = refuse(name, calls.filter(entry => entry === name).length)
      if (refusal) throw refusal
      if (!(name in answers)) throw new Error(`unexpected ${name}`)
      return answers[name] as T
    },
  } as unknown as KernelLink
  const navigator = {
    kernels: {
      get: () => ({ order: [kernelId], byId: { [kernelId]: { link: { state: "ready" } } } }),
      subscribe: () => () => {},
    },
    openViewLink: () => link,
  } as unknown as Navigator
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const store = createDataStore({ principal: "person", persistence: null })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <RoomExtensions
          navigator={navigator}
          kernelId={kernelId}
          roomId="room-1"
          agentId={options.agentId === undefined ? "a1" : options.agentId}
          fixedAgent={options.fixedAgent ?? false}
          onChanged={() => {}}
        />
      </DataProvider>,
    )
  })
  await flush()
  await flush()
  return {
    host,
    calls,
    setRefuse(next: (requestName: string, call: number) => Error | null) { refuse = next },
    panel: () => host.querySelector<HTMLElement>("[data-room-extensions]"),
    error: () => host.querySelector<HTMLElement>("[data-extension-error]"),
    retry: () => host.querySelector<HTMLButtonElement>("[data-extension-retry]"),
    apply: () => host.querySelector<HTMLButtonElement>("[data-extension-apply]"),
    rows: () => [...host.querySelectorAll<HTMLElement>("[data-extension-row]")],
    clickRetry: async () => {
      const button = host.querySelector<HTMLButtonElement>("[data-extension-retry]")
      assert.ok(button, "Try again button is rendered")
      await act(async () => { button.click() })
      await flush()
      await flush()
    },
  }
}

test("row 2114: when the machine refuses an extensions list read, the Room Extensions view shows the reason and Try again reloads it", async t => {
  const view = await mountExtensions(t, {
    refuse: (name, call) => (name === "ListMcpServers" && call === 1
      ? new Error("relay transport `list_mcp_servers` failed with code `target_backpressure` (retryable=true): local browser request queue is full")
      : null),
  })
  assert.equal(view.panel()?.dataset.phase, "failed")
  const error = view.error()
  assert.ok(error, "refusal reason is visibly rendered on screen")
  assert.equal(error.getAttribute("role"), "alert")
  assert.match(error.textContent ?? "", /Local browser request queue is full\./)
  const retry = view.retry()
  assert.ok(retry && !retry.disabled, "Try again button is visible and enabled")
  assert.equal(retry.textContent, "Try again")
  assert.equal(view.apply()?.disabled, true, "Apply stays mounted and disabled while failed")
  assert.equal(view.rows().length, 0)

  await view.clickRetry()
  assert.equal(view.panel()?.dataset.phase, "ready")
  assert.ok(view.error() === null)
  assert.ok(view.retry() === null)
  assert.ok(view.apply(), "Apply button remains once the list loads")
  assert.deepEqual(
    view.rows().map(row => row.querySelector("[data-extension-label]")?.textContent),
    ["search", "mail"],
  )
})

test("row 2114: opaque machine errors on read fall back to a load-specific plain message instead of 'could not be changed'", async t => {
  const view = await mountExtensions(t, {
    refuse: (name, call) => (name === "ListMcpServers" && call === 1 ? new Error("ERR_QUEUE_OVERFLOW") : null),
  })
  assert.equal(view.panel()?.dataset.phase, "failed")
  assert.equal(view.error()?.textContent, "The extensions could not be loaded. Try again.")
  await view.clickRetry()
  assert.equal(view.panel()?.dataset.phase, "ready")
})

test("row 2114: when the initial room snapshot read is refused, the view shows the reason and Try again loads agents and extensions", async t => {
  const view = await mountExtensions(t, {
    refuse: (name, call) => (name === "GetRoomListSnapshot" && call === 1 ? new Error("Request queue full; try again shortly.") : null),
  })
  assert.equal(view.panel()?.dataset.phase, "failed")
  assert.match(view.error()?.textContent ?? "", /Request queue full; try again shortly\./)
  assert.ok(view.retry(), "Try again button is rendered when snapshot read is refused")

  await view.clickRetry()
  assert.equal(view.panel()?.dataset.phase, "ready")
  assert.ok(view.error() === null)
  assert.equal(view.rows().length, 2)
})

test("row 2114: fixed-agent workflow node Extensions view shows the refusal reason and reloads the same agent on Try again", async t => {
  const view = await mountExtensions(t, {
    fixedAgent: true,
    agentId: "a2",
    refuse: (name, call) => (name === "ListScripts" && call === 1 ? new Error("Machine is busy.") : null),
  })
  assert.equal(view.panel()?.dataset.phase, "failed")
  assert.match(view.error()?.textContent ?? "", /Machine is busy\./)
  assert.ok(view.retry(), "Try again button is rendered in fixed-agent mode")

  await view.clickRetry()
  assert.equal(view.panel()?.dataset.phase, "ready")
  assert.equal(view.rows().length, 2)
  assert.match(view.host.textContent ?? "", /Writer/)
})

test("warm-cache slice 5 (Room Extensions): warm reopen (even with agentId=null) paints frame 1, holds reorder on pointerdown, drops already-revoked grant quietly, keeps list readable stale offline, and isolates lock/sign-out/machine switch", async t => {
  const store = createDataStore({ principal: "person-a", persistence: null })
  const k2 = "k2" as KernelId
  let stall = false
  let failOffline = false
  let revokeGone = false
  let mcps = [{ name: "search", description: "Web search" }, { name: "mail", description: "Mail access" }]
  let grants: Array<{ kind: string; name: string }> = [{ kind: "mcp", name: "search" }]
  let releaseRefresh: (() => void) | null = null

  const makeLink = (id: KernelId) => ({
    kernelId: id,
    status: () => ({ state: failOffline ? "reconnecting" : "ready" }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchResources: async () => {},
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async <T,>(request: unknown): Promise<T> => {
      const name = typeof request === "string" ? request : Object.keys(request as object)[0]!
      if (id === k2) return new Promise<T>(() => {})
      if (name === "RevokeAgentExtension") {
        if (revokeGone) throw new Error("Extension grant not found — already revoked")
        grants = []
        return { AgentExtensionRevoked: { agent: { id: "a1", alias: "agent-1", extension_grants: grants } } } as T
      }
      if (failOffline) throw new Error("Machine is offline")
      if (stall) {
        if (name === "GetRoomListSnapshot") {
          await new Promise<void>(resolve => { releaseRefresh = resolve })
        } else {
          return new Promise<T>(() => {})
        }
      }
      if (name === "GetRoomListSnapshot") {
        return {
          RoomListSnapshot: {
            snapshot: {
              schema_version: 14,
              inventory_version: "v",
              structural_version: "s",
              activity_revision: "a",
              sessions: [{
                id: "room-1",
                status: "Active",
                directory: "/work",
                agents: [{ id: "a1", alias: "agent-1", extension_grants: grants }],
              }],
            },
          },
        } as T
      }
      if (name === "ListMcpServers") return { McpServersListed: { mcps } } as T
      if (name === "ListScripts") return { ScriptsListed: { scripts: [] } } as T
      if (name === "ListConnectors") return { ConnectorsListed: { connectors: [] } } as T
      if (name === "ListEnvironments") return { EnvironmentsListed: { environments: [] } } as T
      if (name === "ListCredentials") return { CredentialsListed: { credentials: [] } } as T
      throw new Error(`unexpected ${name}`)
    },
  }) as unknown as KernelLink

  const navigator = {
    kernels: {
      get: () => ({ order: [kernelId, k2], byId: { [kernelId]: { link: { state: "ready" } }, [k2]: { link: { state: "ready" } } } }),
      subscribe: () => () => {},
    },
    openViewLink: (id: KernelId) => makeLink(id),
  } as unknown as Navigator

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => root.unmount()); host.remove() })

  const labels = () => [...host.querySelectorAll("[data-extension-label]")].map(el => el.textContent)

  // 1. Cold open populates DataStore; unmount, stall reads, reopen with agentId=null -> Frame 1 ALREADY shows agents & rows!
  await act(async () => root.render(
    <DataProvider store={store}>
      <RoomExtensions navigator={navigator} kernelId={kernelId} roomId="room-1" agentId="a1" onChanged={() => {}} />
    </DataProvider>,
  ))
  await flush()
  await flush()
  assert.deepEqual(labels(), ["search", "mail"])

  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  stall = true
  await act(async () => root.render(
    <DataProvider store={store}>
      <RoomExtensions navigator={navigator} kernelId={kernelId} roomId="room-1" agentId={null} onChanged={() => {}} />
    </DataProvider>,
  ))
  assert.ok(host.querySelector(".workflow-extensions-loading") === null, "warm reopen never flashes loading")
  assert.deepEqual(labels(), ["search", "mail"], "warm reopen with agentId=null paints remembered extensions on Frame 1")

  // 2. Condition 3: pointerdown holds background reorder until pointer lifts!
  const sections = host.querySelector<HTMLElement>(".workflow-extensions-sections")!
  mcps = [{ name: "mail", description: "Mail access" }, { name: "search", description: "Web search" }]
  await act(async () => { sections.dispatchEvent(new window.Event("pointerdown", { bubbles: true })) })
  stall = false
  await act(async () => { releaseRefresh?.() })
  await flush()
  await flush()
  assert.deepEqual(labels(), ["search", "mail"], "rows stay frozen while finger is down")
  await act(async () => { sections.dispatchEvent(new window.Event("pointerup", { bubbles: true })) })
  assert.deepEqual(labels(), ["mail", "search"], "reordered extensions apply smoothly after pointer lifts")

  // 3. Condition 2: revoking an already-revoked grant succeeds quietly with NO error alert!
  revokeGone = true
  const searchBox = host.querySelector<HTMLInputElement>("[data-extension-toggle='mcp:search']")!
  await act(async () => { searchBox.click() })
  const applyBtn = host.querySelector<HTMLButtonElement>("[data-extension-apply]")!
  await act(async () => { applyBtn.click() })
  await flush()
  await flush()
  assert.ok(host.querySelector("[data-extension-error]") === null, "no error alert when revoking an already-gone grant")
  assert.equal(searchBox.checked, false, "already-gone grant unchecked cleanly")
  revokeGone = false

  // 4. Condition 4: offline keeps known extensions readable with explicit stale indicator (not wiped to error)!
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  failOffline = true
  await act(async () => root.render(
    <DataProvider store={store}>
      <RoomExtensions navigator={navigator} kernelId={kernelId} roomId="room-1" agentId="a1" onChanged={() => {}} />
    </DataProvider>,
  ))
  await flush()
  await flush()
  assert.deepEqual(labels(), ["mail", "search"], "offline keeps known extensions readable")
  assert.ok(host.querySelector("[data-room-extensions-stale='true']"), "offline shows explicit stale note")
  assert.ok(host.querySelector("[data-extension-error]") === null, "offline with cached data does not wipe list to error")
  failOffline = false

  // 5. Condition 1a: switching machines never flashes k1's extensions for k2!
  await act(async () => root.render(
    <DataProvider store={store}>
      <RoomExtensions navigator={navigator} kernelId={k2} roomId="room-1" agentId="a1" onChanged={() => {}} />
    </DataProvider>,
  ))
  assert.deepEqual(labels(), [], "switching machines never flashes previous machine's extensions")

  // 6. Condition 1b: screen lock hides cached extensions synchronously; unlock restores cleanly!
  stall = true
  await act(async () => root.render(
    <DataProvider store={store}>
      <RoomExtensions navigator={navigator} kernelId={kernelId} roomId="room-1" agentId="a1" onChanged={() => {}} />
    </DataProvider>,
  ))
  assert.deepEqual(labels(), ["mail", "search"])
  const lockState: DeviceLockState = {
    pin_configured: true, locked: true, chariox_locked: true, shell_locked: false,
    screen_blanked: false, auto_lock_secs: 300, failed_attempts: 0, retry_after_ms: 0, enforced_for_client: true,
  }
  await act(async () => { store.put(deviceLockResource, kernelId, undefined, lockState) })
  assert.deepEqual(labels(), [], "screen lock hides cached extensions synchronously")
  await act(async () => { store.put(deviceLockResource, kernelId, undefined, { ...lockState, locked: false, chariox_locked: false }) })
  assert.deepEqual(labels(), ["mail", "search"])

  // 7. Condition 1c: sign-out/purge clears cached extensions synchronously!
  await act(async () => { await store.purge() })
  assert.deepEqual(labels(), [], "sign-out/purge clears cached extensions synchronously")
})

test("warm-cache slice 5: explicit uncached agent B is never replaced by cached agent A, and Apply targets B", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  const appliedTargets: string[] = []
  const navigator = {
    kernels: {
      get: () => ({ order: [kernelId], byId: { [kernelId]: { link: { state: "ready" } } } }),
      subscribe: () => () => {},
    },
    openViewLink() {
      return {
        status: () => ({ state: "ready", protocol: 1138 }),
        onStatus: () => () => {},
        close: () => Promise.resolve(),
        send(req: Record<string, unknown>) {
          const name = Object.keys(req)[0] ?? ""
          if (name === "GetRoomListSnapshot") {
            return Promise.resolve({
              RoomListSnapshot: {
                snapshot: {
                  schema_version: 14, inventory_version: "v", structural_version: "s", activity_revision: "a",
                  sessions: [{
                    id: "room-1", status: "Active", directory: "/work",
                    agents: [
                      { id: "a1", alias: "Agent A", extension_grants: [{ kind: "mcp", name: "search" }] },
                      { id: "b1", alias: "Agent B", extension_grants: [] },
                    ],
                  }],
                },
              },
            })
          }
          if (name === "ListMcpServers") return Promise.resolve({ McpServersListed: { mcps: [{ name: "search", description: "Web search" }] } })
          if (name === "ListScripts") return Promise.resolve({ ScriptsListed: { scripts: [] } })
          if (name === "ListConnectors") return Promise.resolve({ ConnectorsListed: { connectors: [] } })
          if (name === "ListEnvironments") return Promise.resolve({ EnvironmentsListed: { environments: [] } })
          if (name === "ListCredentials") return Promise.resolve({ CredentialsListed: { credentials: [] } })
          if (name === "GrantAgentExtension") {
            const cmd = req.GrantAgentExtension as { readonly agent_ref: string }
            appliedTargets.push(cmd.agent_ref)
            return Promise.resolve({
              AgentExtensionGranted: {
                agent: { id: "b1", alias: "Agent B", extension_grants: [{ kind: "mcp", name: "search" }] },
              },
            })
          }
          return Promise.resolve({})
        },
      }
    },
  } as unknown as Navigator

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => root.unmount()); host.remove() })

  // 1. Open Extensions for agent A (populates cache for a1).
  await act(async () => root.render(
    <DataProvider store={store}>
      <RoomExtensions navigator={navigator} kernelId={kernelId} roomId="room-1" agentId="a1" onChanged={() => {}} />
    </DataProvider>,
  ))
  await flush()
  await flush()
  assert.equal(host.querySelector<HTMLInputElement>("[data-extension-toggle='mcp:search']")?.checked, true)

  // 2. Unmount and reopen explicitly for uncached agent B -> must target b1 (not cached a1) and Apply grants to b1!
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  await act(async () => root.render(
    <DataProvider store={store}>
      <RoomExtensions navigator={navigator} kernelId={kernelId} roomId="room-1" agentId="b1" onChanged={() => {}} />
    </DataProvider>,
  ))
  await flush()
  await flush()
  const box = host.querySelector<HTMLInputElement>("[data-extension-toggle='mcp:search']")!
  assert.equal(box.checked, false, "explicit uncached agent B starts with B's own grants, not A's cached grants")
  await act(async () => { box.click() })
  const applyBtn = host.querySelector<HTMLButtonElement>("[data-extension-apply]")!
  await act(async () => { applyBtn.click() })
  await flush()
  assert.deepEqual(appliedTargets, ["b1"], "Apply must target explicitly requested agent B")
})
