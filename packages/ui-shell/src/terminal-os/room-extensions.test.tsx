// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelId, type KernelLink, type Navigator } from "@chariox/terminal-domain"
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
  assert.equal(view.error(), null)
  assert.equal(view.retry(), null)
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
  assert.equal(view.error(), null)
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
