// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomExtensions } from "@chariox/terminal-domain"
import { startRoomExtensions } from "./room-extensions-session.js"

/** A machine that answers when the test says so: one agent that may use `search`, with `search` and `mail` installed. */
function machine() {
  const waiting: (() => void)[] = []
  const answers: Record<string, unknown> = {
    GetRoomListSnapshot: { RoomListSnapshot: { snapshot: { schema_version: 14, inventory_version: "v", structural_version: "s", activity_revision: "a", sessions: [{ id: "r", status: "Active", directory: "/work", agents: [{ id: "a", alias: "agent-1", extension_grants: [{ kind: "mcp", name: "search" }] }] }] } } },
    ListMcpServers: { McpServersListed: { mcps: [{ name: "search" }, { name: "mail" }] } }, ListScripts: { ScriptsListed: { scripts: [] } }, ListConnectors: { ConnectorsListed: { connectors: [] } },
    ListEnvironments: { EnvironmentsListed: { environments: [] } }, ListCredentials: { CredentialsListed: { credentials: [] } },
  }
  const link = {
    onStatus: () => () => {},
    send: (request: unknown) => new Promise((resolve, reject) => waiting.push(() => { const name = typeof request === "string" ? request : Object.keys(request as object)[0]!; name in answers ? resolve(answers[name]) : reject(new Error(`no ${name}`)) })),
  }
  const answer = async () => { for (let i = 0; i < 20; i++) { waiting.splice(0).forEach(one => one()); await new Promise(resolve => setTimeout(resolve, 0)) } }
  return { link: link as never, answer }
}
const memory = () => { const kept = new Map<string, RoomExtensions>(); return { kept, read: (agent: string) => kept.get(agent) ?? null, save: (agent: string, value: RoomExtensions) => { kept.set(agent, value) } } }

test("the Extensions of an agent stand there at once when they are opened again, and a tick made before the machine answers stays", async () => {
  const known = memory(), first = machine()
  const opened = startRoomExtensions(first.link, "r", "a", () => {}, false, known)
  assert.equal(opened.state.get().listed, false, "nothing is known the first time")
  await first.answer()
  assert.equal(opened.state.get().phase, "ready", opened.state.get().reason)
  assert.deepEqual(opened.state.get().rows.map(row => row.name), ["search", "mail"])
  opened.close()

  const again = machine(), reopened = startRoomExtensions(again.link, "r", "a", () => {}, false, known)
  const now = () => { const { phase, agentId, listed, rows, applied, draft } = reopened.state.get(); return { phase, agentId, listed, rows: rows.map(row => row.name), applied, draft } }
  assert.deepEqual(now(), { phase: "loading", agentId: "a", listed: true, rows: ["search", "mail"], applied: ["mcp:search"], draft: ["mcp:search"] })
  reopened.toggle("mcp:mail")
  await again.answer()
  assert.deepEqual(now(), { phase: "ready", agentId: "a", listed: true, rows: ["search", "mail"], applied: ["mcp:search"], draft: ["mcp:search", "mcp:mail"] })
  assert.deepEqual(known.kept.get("a")!.applied, ["mcp:search"], "a tick that is not applied is not remembered")
  reopened.close()
})
