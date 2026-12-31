// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomExtensions } from "@chariox/terminal-domain"
import { startRoomExtensions } from "./data/room-extensions-session.js"

/** A machine that answers when the test says so. Without other words: one agent that may use `search`, with `search` and `mail` installed. */
function machine(agents: Readonly<Record<string, readonly string[]>> = { a: ["search"] }, installed: readonly string[] = ["search", "mail"]) {
  const waiting: ((lost: boolean) => void)[] = []
  let announce: (status: { readonly state: string }) => void = () => {}
  const answers: Record<string, unknown> = {
    GetRoomListSnapshot: { RoomListSnapshot: { snapshot: { schema_version: 14, inventory_version: "v", structural_version: "s", activity_revision: "a", sessions: [{ id: "r", status: "Active", directory: "/work", agents: Object.entries(agents).map(([id, may]) => ({ id, alias: `agent-${id}`, extension_grants: may.map(name => ({ kind: "mcp", name })) })) }] } } },
    ListMcpServers: { McpServersListed: { mcps: installed.map(name => ({ name })) } }, ListScripts: { ScriptsListed: { scripts: [] } }, ListConnectors: { ConnectorsListed: { connectors: [] } },
    ListEnvironments: { EnvironmentsListed: { environments: [] } }, ListCredentials: { CredentialsListed: { credentials: [] } },
  }
  const link = {
    onStatus: (listen: typeof announce) => { announce = listen; return () => {} },
    send: (request: unknown) => new Promise((resolve, reject) => waiting.push(lost => { const name = typeof request === "string" ? request : Object.keys(request as object)[0]!; name in answers && !lost ? resolve(answers[name]) : reject(new Error(`no ${name}`)) })),
  }
  /** The questions that wait now are answered, or lost with the link. */
  const once = async (lost = false) => { waiting.splice(0).forEach(one => one(lost)); await new Promise(resolve => setTimeout(resolve, 0)) }
  const answer = async () => { for (let i = 0; i < 20; i++) await once() }
  return { link: link as never, answer, once, ready: () => announce({ state: "ready" }) }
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

/** The view opened again over what was known of the agents, before the machine answers. */
async function reopened(known: ReturnType<typeof memory>, then: ReturnType<typeof machine>, before = machine({ a: ["search"], b: ["mail"] }, ["search", "mail", "maps"])) {
  for (const agent of ["a", "b"]) { const once = startRoomExtensions(before.link, "r", agent, () => {}, false, known); await before.answer(); once.close() }
  const session = startRoomExtensions(then.link, "r", "a", () => {}, false, known)
  return { session, now: () => { const { phase, agentId, rows, applied, draft } = session.state.get(); return { phase, agentId, rows: rows.map(row => row.name), applied, draft } } }
}

test("only what the person changed is changed when the machine's list is another one than the remembered", async () => {
  const then = machine({ a: ["mail"] }), { session, now } = await reopened(memory(), then)
  session.toggle("mcp:maps")
  await then.answer()
  // `search` was taken away and `mail` given elsewhere, and `maps` is gone: none of them may stand there as this person's change.
  assert.deepEqual(now(), { phase: "ready", agentId: "a", rows: ["search", "mail"], applied: ["mcp:mail"], draft: ["mcp:mail"] })
  session.close()

  const more = machine({ a: ["search", "mail"] }), second = await reopened(memory(), more)
  second.session.toggle("mcp:search")
  await more.answer()
  assert.deepEqual(second.now(), { phase: "ready", agentId: "a", rows: ["search", "mail"], applied: ["mcp:search", "mcp:mail"], draft: ["mcp:mail"] })
  second.session.close()
})

test("ticks for an agent that is gone do not go to another agent", async () => {
  const then = machine({ b: ["mail"] }, ["search", "mail", "maps"]), { session, now } = await reopened(memory(), then)
  session.toggle("mcp:maps")
  await then.answer()
  assert.deepEqual(now(), { phase: "ready", agentId: "b", rows: ["search", "mail", "maps"], applied: ["mcp:mail"], draft: ["mcp:mail"] })
  session.close()
})

test("another agent can be chosen before the machine answers", async () => {
  const then = machine({ a: ["search"], b: ["mail"] }), { session, now } = await reopened(memory(), then)
  session.toggle("mcp:mail")
  session.chooseAgent("b")
  assert.deepEqual(now(), { phase: "loading", agentId: "b", rows: ["search", "mail", "maps"], applied: ["mcp:mail"], draft: ["mcp:mail"] })
  session.toggle("mcp:search")
  await then.answer()
  assert.deepEqual(now(), { phase: "ready", agentId: "b", rows: ["search", "mail"], applied: ["mcp:mail"], draft: ["mcp:mail", "mcp:search"] })
  session.close()
})

test("a tick made before the answer stays when the reads after it are lost with the link and made again", async () => {
  const then = machine({ a: ["search"], b: ["mail"] }), { session, now } = await reopened(memory(), then)
  session.toggle("mcp:mail")
  await then.once()
  await then.once(true)
  assert.equal(now().phase, "failed")
  then.ready()
  await then.answer()
  assert.deepEqual(now(), { phase: "ready", agentId: "a", rows: ["search", "mail"], applied: ["mcp:search"], draft: ["mcp:search", "mcp:mail"] })
  session.close()
})

test("ticks made for one agent while its list is read do not go to the next one chosen", async () => {
  const then = machine({ a: ["search"], b: ["mail"] }), { session, now } = await reopened(memory(), then)
  await then.once()
  session.toggle("mcp:mail")
  session.chooseAgent("b")
  session.toggle("mcp:search")
  assert.deepEqual(now().draft, ["mcp:mail", "mcp:search"])
  session.chooseAgent("a")
  await then.answer()
  assert.deepEqual(now(), { phase: "ready", agentId: "a", rows: ["search", "mail"], applied: ["mcp:search"], draft: ["mcp:search"] })
  session.close()
})

test("row 2114: retry reloads after a refused read and preserves ticks made before the refusal", async () => {
  const then = machine({ a: ["search"], b: ["mail"] }), { session, now } = await reopened(memory(), then)
  session.toggle("mcp:mail")
  await then.once()
  await then.once(true)
  assert.equal(now().phase, "failed")
  assert.ok(session.state.get().reason.length > 0)
  session.retry()
  assert.equal(now().phase, "loading")
  // A second retry while already loading is a no-op and does not start a duplicate read.
  session.retry()
  await then.answer()
  assert.deepEqual(now(), { phase: "ready", agentId: "a", rows: ["search", "mail"], applied: ["mcp:search"], draft: ["mcp:search", "mcp:mail"] })
  session.close()
})

test("row 2114: choosing another agent while retry snapshot is in flight supersedes the retry snapshot", async () => {
  const then = machine({ a: ["search"], b: ["mail"] }), { session, now } = await reopened(memory(), then)
  await then.once()
  await then.once(true)
  assert.equal(now().phase, "failed")
  session.retry()
  assert.equal(now().phase, "loading")
  session.chooseAgent("b")
  await then.answer()
  assert.deepEqual(now(), { phase: "ready", agentId: "b", rows: ["search", "mail"], applied: ["mcp:mail"], draft: ["mcp:mail"] })
  session.close()
})

test("row 2994: Extensions still open for a Room on a later Room-list page beyond the first 100", async () => {
  const firstPageSessions = Array.from({ length: 100 }, (_, i) => ({ id: `r-${i}`, status: "Active", directory: "/work", agents: [] }))
  const targetRoom = { id: "r-105", status: "Active", directory: "/work/older", agents: [{ id: "agent-older", alias: "older", extension_grants: [{ kind: "mcp", name: "search" }] }] }
  const sent: string[] = []
  const link = {
    onStatus: () => () => {},
    send: async (request: Record<string, unknown>) => {
      const name = Object.keys(request)[0]!
      sent.push(name)
      if (name === "GetRoomListSnapshot") {
        return { RoomListSnapshot: { snapshot: { schema_version: 14, inventory_version: "v1", structural_version: "s1", activity_revision: "a1", sessions: firstPageSessions, sessions_total: 101, sessions_next_cursor: "page-2" } } }
      }
      if (name === "ListRoomListSessions") {
        return { RoomListSessionsListed: { page: { sessions: [targetRoom], total: 101, next_cursor: null } } }
      }
      if (name === "ListMcpServers") return { McpServersListed: { mcps: [{ name: "search" }, { name: "mail" }] } }
      if (name === "ListScripts") return { ScriptsListed: { scripts: [] } }
      if (name === "ListConnectors") return { ConnectorsListed: { connectors: [] } }
      if (name === "ListEnvironments") return { EnvironmentsListed: { environments: [] } }
      if (name === "ListCredentials") return { CredentialsListed: { credentials: [] } }
      throw new Error(`unexpected ${name}`)
    },
  }
  const opened = startRoomExtensions(link as never, "r-105", "agent-older", () => {}, false)
  for (let i = 0; i < 20 && opened.state.get().phase === "loading"; i++) await new Promise(resolve => setTimeout(resolve, 0))
  assert.equal(opened.state.get().phase, "ready", opened.state.get().reason)
  assert.equal(opened.state.get().agentId, "agent-older")
  assert.deepEqual(opened.state.get().applied, ["mcp:search"])
  assert.ok(sent.includes("ListRoomListSessions"), "must page beyond the first snapshot page")
  opened.close()
})
