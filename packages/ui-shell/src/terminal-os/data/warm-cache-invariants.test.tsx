// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  kernelAccessGrantsResource,
  type ExternalAgentAccessGrantRecord,
  type KernelAccessGrantsService,
  type KernelId,
  type KernelMessagesClient,
  type MessagesStatus,
  type Navigator,
  type OutlineKernel,
  type SmsMessageRecord,
  type SmsThreadSummary,
} from "@chariox/terminal-domain"
import { messagesThreadsResource } from "@chariox/terminal-domain/messages"
import { archivedRoomsResource, type ArchivedRoom } from "@chariox/terminal-domain/dist/room/archived-rooms.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { DataProvider } from "./data-context.js"
import { useAgentAccess } from "./use-agent-access.js"
import { useArchivedRooms } from "./use-archived-rooms.js"
import { useBrowserSignedInSites } from "./use-browser-signed-in-sites.js"
import { useMessagesData } from "./use-messages-client.js"
import { useSpeechStatus } from "./use-speech-status.js"
import { startRoomExtensions } from "./room-extensions-session.js"
import { CallVoiceRow } from "../programs/phone/call-voice-row.js"
import { SettingsAgentAccess } from "../settings-agent-access.js"

const flush = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })

const kernelOf = (id: string, name = id): OutlineKernel => ({
  id: id as KernelId,
  name,
  connectivity: { state: "connected", protocol: 1090 },
  capabilities: { browser_signed_in_sites: true, external_agent_access: true },
  projects: [],
  rooms: [],
} as unknown as OutlineKernel)

const baseSmsStatus: MessagesStatus = {
  sms_capable: true,
  modem_name: "OnePlus 6",
  unread_count: 1,
  threads_revision: 1,
  rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] },
} as unknown as MessagesStatus

const threadOf = (id: string, peer: string, preview: string): SmsThreadSummary => ({
  thread_id: id,
  peer,
  contact_name: peer,
  can_reply: true,
  last_message_preview: preview,
  last_message_at_ms: 1_700_000_000_000,
  unread_count: 0,
  last_message_direction: "inbound",
} as unknown as SmsThreadSummary)

const messageOf = (id: string, body: string): SmsMessageRecord => ({
  message_id: id,
  seq: 1,
  direction: "outbound",
  state: "sent",
  body,
  timestamp_ms: 1_700_000_000_000,
} as unknown as SmsMessageRecord)

test("Messages: switching machine A->B mid-send and mid-read never mixes SMS lists or pollutes DataStore", async t => {
  const kA = kernelOf("k-msg-a", "Phone A")
  const kB = kernelOf("k-msg-b", "Phone B")
  const tA1 = threadOf("ta-1", "Alice A", "Hello from A")
  const tA2 = threadOf("ta-2", "Sent A", "Late send on A")
  const tB1 = threadOf("tb-1", "Bob B", "Hello from B")

  let resolveSendA!: (v: { thread: SmsThreadSummary; message: SmsMessageRecord }) => void
  let resolveLateListA!: (v: { threads: readonly SmsThreadSummary[]; unread_count: number }) => void
  let listCallsA = 0

  const clientA = {
    kernelId: kA.id,
    status: async () => baseSmsStatus,
    listThreads: async () => {
      listCallsA += 1
      if (listCallsA === 1) return { threads: [tA1], unread_count: 0 }
      return new Promise<{ threads: readonly SmsThreadSummary[]; unread_count: number }>(r => { resolveLateListA = r })
    },
    getThread: async () => ({ thread: tA1, messages: [] }),
    send: () => new Promise<{ thread: SmsThreadSummary; message: SmsMessageRecord }>(r => { resolveSendA = r }),
    deleteMessage: async () => ({ unread_count: 0 }),
    deleteThread: async () => ({ unread_count: 0 }),
    markRead: async () => {},
    setRules: async (r: unknown) => r,
  } as unknown as KernelMessagesClient

  const clientB = {
    kernelId: kB.id,
    status: async () => baseSmsStatus,
    listThreads: async () => ({ threads: [tB1], unread_count: 0 }),
    getThread: async () => ({ thread: tB1, messages: [] }),
    send: async () => ({ thread: tB1, message: messageOf("mb-1", "hi") }),
    deleteMessage: async () => ({ unread_count: 0 }),
    deleteThread: async () => ({ unread_count: 0 }),
    markRead: async () => {},
    setRules: async (r: unknown) => r,
  } as unknown as KernelMessagesClient

  const store = createDataStore({ principal: "user-a", persistence: null })
  let latest!: ReturnType<typeof useMessagesData>
  function Probe({ client, initial }: { readonly client: KernelMessagesClient; readonly initial: KernelId }) {
    latest = useMessagesData(undefined, initial, [kA, kB], false, client)
    return null
  }
  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  await act(async () => root.render(<DataProvider store={store}><Probe client={clientA} initial={kA.id} /></DataProvider>))
  await flush()
  assert.deepEqual(latest.threads.map(x => x.thread_id), ["ta-1"])

  // Start BOTH a refresh read AND a send on machine A, then switch immediately to machine B before either completes.
  const pendingRefresh = latest.refresh()
  const pendingSend = latest.sendMessage("Sent A", "Late send on A")
  await flush()

  await act(async () => root.render(<DataProvider store={store}><Probe client={clientB} initial={kB.id} /></DataProvider>))
  await flush()
  assert.deepEqual(latest.threads.map(x => x.thread_id), ["tb-1"])

  // Now resolve machine A's stale in-flight read and send.
  await act(async () => {
    resolveLateListA({ threads: [tA1, threadOf("ta-stale", "Stale", "Should not land in B")], unread_count: 0 })
    resolveSendA({ thread: tA2, message: messageOf("ma-2", "Late send on A") })
    await Promise.all([pendingRefresh, pendingSend])
  })
  await flush()

  // Machine B's list must contain ONLY Bob B, and Machine A's DataStore entry must NEVER contain Bob B!
  assert.deepEqual(latest.threads.map(x => x.thread_id), ["tb-1"], "machine A late responses never land in machine B")
  const viewA = store.view(messagesThreadsResource, kA.id, undefined)
  assert.equal(viewA.state, "data")
  assert.equal(viewA.data.some(x => x.thread_id === "tb-1"), false, "machine B's threads never written into machine A's DataStore entry")
  assert.equal(viewA.data.some(x => x.thread_id === "ta-stale"), false, "stale A read ignored after switch")

  // Direct principal switch user-a -> user-b without sign-out clears A and loads B cleanly.
  await act(async () => { await store.settlePrincipal("user-b") })
  await flush()
  assert.deepEqual(latest.threads.map(x => x.thread_id), ["tb-1"], "direct principal switch A->B resumes cleanly for B")
})

test("Messages: explicit refusal (not offline) clears cached list; unrelated 'not found'/'expired' never deletes thread", async t => {
  const kA = kernelOf("k-msg-refuse", "Phone Refuse")
  const t1 = threadOf("t-1", "Ada", "Saved message")
  let listError: Error | null = null
  let deleteError: Error | null = null

  const client = {
    kernelId: kA.id,
    status: async () => baseSmsStatus,
    listThreads: async () => {
      if (listError) throw listError
      return { threads: [t1], unread_count: 0 }
    },
    getThread: async () => ({ thread: t1, messages: [messageOf("m-1", "Saved message")] }),
    send: async () => ({ thread: t1, message: messageOf("m-2", "x") }),
    deleteMessage: async () => ({ unread_count: 0 }),
    deleteThread: async () => {
      if (deleteError) throw deleteError
      return { unread_count: 0 }
    },
    markRead: async () => {},
    setRules: async (r: unknown) => r,
  } as unknown as KernelMessagesClient

  const store = createDataStore({ principal: "user-a", persistence: null })
  let latest!: ReturnType<typeof useMessagesData>
  function Probe() {
    latest = useMessagesData(undefined, kA.id, [kA], false, client)
    return null
  }
  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  await flush()
  assert.deepEqual(latest.threads.map(x => x.thread_id), ["t-1"])

  // Unrelated "not found" / "expired" on deleteThread must NOT silently drop the thread!
  deleteError = new Error("Modem device not found")
  await act(async () => { await latest.deleteThread("t-1") })
  assert.deepEqual(latest.threads.map(x => x.thread_id), ["t-1"], "unrelated 'not found' must not delete live thread")
  assert.match(latest.error ?? "", /Modem device not found/)

  deleteError = new Error("Session token expired")
  await act(async () => { await latest.deleteThread("t-1") })
  assert.deepEqual(latest.threads.map(x => x.thread_id), ["t-1"], "unrelated 'expired' must not delete live thread")
  assert.match(latest.error ?? "", /Session token expired/)

  // Explicit machine refusal on refresh must clear cached list (NEVER leave stale SMS threads visible below error)!
  listError = new Error("Permission denied by kernel policy")
  await act(async () => { await latest.refresh() })
  assert.deepEqual(latest.threads, [], "explicit refusal clears stale cached threads")
  assert.equal(latest.stale, false, "explicit refusal is never labeled offline/stale")
  assert.match(latest.error ?? "", /Permission denied/)
  assert.notEqual(store.view(messagesThreadsResource, kA.id, undefined).state, "data", "refusal clears DataStore entry too")
})

test("Archived Rooms: retainKernels/forget has no stale fallback, pointerup after direct switch leaks nothing, unrelated 'not found' surfaces", async t => {
  const kA = kernelOf("k-arch-a", "Studio A")
  const room1: ArchivedRoom = { id: "r-1", alias: "old-room", project_id: null, archived_at_ms: 100 }
  const room2: ArchivedRoom = { id: "r-2", alias: "pre-switch-room", project_id: null, archived_at_ms: 200 }
  let pushRooms!: (rooms: readonly ArchivedRoom[]) => void
  const navigator = {
    watchKernelResource: (_id: KernelId, _res: unknown, _p: unknown, _o: unknown, cb: (rooms: readonly ArchivedRoom[]) => void) => {
      pushRooms = cb
      return () => {}
    },
    requestKernel: async () => { throw new Error("Helper binary not found") },
  } as unknown as Navigator

  const store = createDataStore({ principal: "user-a", persistence: null })
  let latest!: ReturnType<typeof useArchivedRooms>
  function Probe() {
    latest = useArchivedRooms(navigator, [kA])
    return null
  }
  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  await act(async () => { pushRooms([room1]) })
  assert.deepEqual(latest.rows.map(r => r.room.id), ["r-1"])

  // Unrelated "not found" error on restore must NOT silently drop the archived room!
  let restoreOk = true
  await act(async () => { restoreOk = await latest.restore.run(latest.rows[0]!) })
  assert.equal(restoreOk, false, "unrelated 'not found' must fail restore instead of pretending room is already gone")
  assert.deepEqual(latest.rows.map(r => r.room.id), ["r-1"], "unrelated 'not found' keeps archived room intact")

  // Pointer down holds a pending reorder; direct principal switch user-a -> user-b clears pending updates before pointerup!
  await act(async () => { latest.holdReorder(true) })
  await act(async () => { pushRooms([room2, room1]) })
  await act(async () => { await store.settlePrincipal("user-b") })
  await act(async () => { window.dispatchEvent(new window.Event("pointerup")) })
  await flush()
  assert.deepEqual(latest.rows, [], "pointerup after direct switch never flushes pre-switch archived rooms")
  assert.notEqual(store.view(archivedRoomsResource, kA.id, undefined).state, "data", "DataStore stays clean after direct switch + pointerup")

  // retainKernels(new Set()) / forget drops the list with no local byKernel shadow fallback!
  await act(async () => { pushRooms([room1]) })
  const rowsNow = () => latest.rows
  assert.deepEqual(rowsNow().map(r => r.room.id), ["r-1"])
  await act(async () => { store.retainKernels(new Set()) })
  assert.deepEqual(rowsNow(), [], "retainKernels(empty) removes rooms immediately with no local shadow fallback")
})

test("Signed-in Sites, Speech Status, Agent Access & Room Extensions: explicit refusal clears cache; unrelated 'expired'/'not found' never drops rows", async t => {
  const kA = kernelOf("k-refuse-all", "Studio Refuse")
  const store = createDataStore({ principal: "user-a", persistence: null })

  // 1. Browser Signed-in Sites: explicit refusal clears cache & unrelated "not found" keeps site
  let sitesMode: "ok" | "refuse" = "ok"
  let signOutErr: Error | null = null
  const host = {
    open: () => ({
      client: Promise.resolve({
        send: async (req: { readonly KernelBrowser?: { readonly command?: { readonly op?: string } } }) => {
          if (req.KernelBrowser?.command?.op === "sign_out_site") {
            if (signOutErr) throw signOutErr
            return { KernelBrowser: { result: { state: "ready", sites: [] } } }
          }
          if (sitesMode === "refuse") throw new Error("Policy refused browser inspection")
          return { KernelBrowser: { result: { state: "ready", sites: [{ site: "github.com", cookie_count: 2 }] } } }
        },
      }),
      close: async () => {},
    }),
  } as unknown as RoomBrowserHost

  let sitesHook!: ReturnType<typeof useBrowserSignedInSites>
  function SitesProbe() {
    sitesHook = useBrowserSignedInSites(host, [kA.id])
    return null
  }
  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  await act(async () => root.render(<DataProvider store={store}><SitesProbe /></DataProvider>))
  await flush()
  assert.deepEqual(sitesHook.byKernel.get(kA.id)?.sites.map(s => s.site), ["github.com"])

  // Unrelated "not found" on signOut must NOT silently delete github.com
  signOutErr = new Error("Browser binary not found")
  await act(async () => { await sitesHook.signOut(kA.id, "github.com").catch(() => {}) })
  assert.deepEqual(sitesHook.byKernel.get(kA.id)?.sites.map(s => s.site), ["github.com"])

  // Explicit refusal on refresh must clear cache (not stay stale!) and reopen must NOT show github.com
  sitesMode = "refuse"
  await act(async () => { await sitesHook.refresh(kA.id) })
  assert.equal(sitesHook.byKernel.get(kA.id)?.status, "error")
  assert.deepEqual(sitesHook.byKernel.get(kA.id)?.sites, [])
  assert.equal(sitesHook.byKernel.get(kA.id)?.stale, false)

  // 2. Speech Status: explicit refusal clears cached status instead of marking offline/stale
  type SpeechSnap = { readonly configured: boolean; readonly service: string; readonly model: { readonly state: string } }
  let speechMode: "ok" | "refuse" = "ok"
  const speechSource = {
    status: async (): Promise<SpeechSnap> => {
      if (speechMode === "refuse") throw new Error("Access denied by policy")
      return { configured: true, service: "local", model: { state: "ready" } }
    },
  }
  let speechHook!: ReturnType<typeof useSpeechStatus<SpeechSnap>>
  function SpeechProbe() {
    speechHook = useSpeechStatus(speechSource, kA.id, "dictation.status")
    return null
  }
  await act(async () => root.render(<DataProvider store={store}><SpeechProbe /></DataProvider>))
  await flush()
  assert.ok(speechHook.status, "warm speech status loaded")
  speechMode = "refuse"
  await act(async () => { speechHook.refresh() })
  await flush()
  assert.equal(speechHook.status, null, "explicit refusal clears speech cache")
  assert.equal(speechHook.unreadable, true)
  assert.equal(speechHook.stale, false, "explicit refusal never sets stale/offline")

  // 3. Agent Access: explicit refusal clears cached grants, and 'Session token expired' / revoke-all never silently drop grants!
  const grant1: ExternalAgentAccessGrantRecord = {
    grantId: "g-1", holderPid: 101, holderExecutable: "/usr/bin/codex", holderHarness: "codex",
    term: "until_holder_exits", expiresAtMs: null, covered: [],
  } as unknown as ExternalAgentAccessGrantRecord
  let accessMode: "ok" | "refuse" = "ok"
  let revokeErr: Error | null = null
  const accessService: KernelAccessGrantsService = {
    list: async () => {
      if (accessMode === "refuse") throw new Error("Forbidden by machine policy")
      return [grant1]
    },
    revoke: async () => { if (revokeErr) throw revokeErr },
  }
  let accessHook!: ReturnType<typeof useAgentAccess>
  function AccessProbe() {
    accessHook = useAgentAccess([kA], accessService, 0)
    return <SettingsAgentAccess kernels={[kA]} access={accessService} pollMs={0} />
  }
  await act(async () => root.render(<DataProvider store={store}><AccessProbe /></DataProvider>))
  await flush()
  assert.deepEqual(accessHook.grants.map(g => g.grantId), ["g-1"])

  // "Session token expired" on single revoke AND on revoke-all (grantId === null) must NOT silently drop g-1!
  revokeErr = new Error("Session token expired")
  await act(async () => { await accessHook.revoke(kA.id, "g-1", "Codex") })
  assert.deepEqual(accessHook.grants.map(g => g.grantId), ["g-1"], "'Session token expired' must not drop live grant")
  assert.match(accessHook.revokeFailure ?? "", /Could not revoke/)

  await act(async () => { await accessHook.revoke(kA.id, null, "all grants") })
  assert.deepEqual(accessHook.grants.map(g => g.grantId), ["g-1"], "revoke-all must never silently drop grants on error")

  // Explicit refusal on list clears DataStore & renders read error (NOT "Offline" and NOT "No external agent holds access.")
  accessMode = "refuse"
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  await act(async () => root.render(<DataProvider store={store}><AccessProbe /></DataProvider>))
  await flush()
  assert.deepEqual(accessHook.grants, [], "explicit refusal clears cached grants")
  assert.equal(accessHook.stale, false, "explicit refusal is never labeled offline")
  assert.notEqual(store.view(kernelAccessGrantsResource, kA.id, undefined).state, "data")
  assert.ok(el.querySelector("[data-agent-access-error='true']"), "explicit refusal shows error line")
  assert.equal(el.querySelector("[data-agent-access-empty]"), null, "explicit refusal never shows fake empty state")

  // 4. Room Extensions: unrelated "not found" on revoke does NOT silently claim success; refusal clears remembered cache
  let forgotten: string[] = []
  let extSendCount = 0
  const extSession = startRoomExtensions(
    {
      status: () => ({ state: "ready" as const }),
      onStatus: () => () => {},
      send: async (req: Record<string, unknown>) => {
        extSendCount += 1
        const name = Object.keys(req)[0] ?? ""
        if (name === "RevokeAgentExtension") throw new Error("Helper config file not found")
        if (name === "GetRoomListSnapshot") {
          if (extSendCount > 4) throw new Error("Permission denied by room policy")
          return {
            RoomListSnapshot: {
              snapshot: {
                schema_version: 14, inventory_version: "v", structural_version: "s", activity_revision: "a",
                sessions: [{
                  id: "room-1", status: "Active", directory: "/work",
                  agents: [{ id: "agent-1", alias: "Agent 1", extension_grants: [{ kind: "mcp", name: "github" }] }],
                }],
              },
            },
          }
        }
        if (name === "ListMcpServers") return { McpServersListed: { mcps: [{ name: "github", description: "GitHub" }] } }
        if (name === "ListScripts") return { ScriptsListed: { scripts: [] } }
        if (name === "ListConnectors") return { ConnectorsListed: { connectors: [] } }
        if (name === "ListCredentials") return { CredentialsListed: { credentials: [] } }
        if (name === "ListEnvironments") return { EnvironmentsListed: { environments: [] } }
        return {}
      },
      close: async () => {},
    } as never,
    "room-1",
    "agent-1",
    () => {},
    false,
    { read: () => null, save: () => {}, forget: id => forgotten.push(id) },
  )
  await flush()
  extSession.toggle("mcp:github")
  await extSession.apply()
  assert.equal(extSession.state.get().notice?.phase, "failed", "unrelated 'file not found' on revoke must surface failure")
  assert.deepEqual(extSession.state.get().applied, ["mcp:github"], "unrelated 'file not found' must not drop applied grant")

  // Explicit refusal on reopen clears remembered rows and calls forget()
  extSession.close()
  const extRefuseSession = startRoomExtensions(
    {
      status: () => ({ state: "ready" as const }),
      onStatus: () => () => {},
      send: async () => { throw new Error("Permission denied by room policy") },
      close: async () => {},
    } as never,
    "room-1",
    "agent-1",
    () => {},
    false,
    {
      read: () => ({
        agents: [{ id: "agent-1", label: "Agent 1" }],
        rows: [{ key: "mcp:github", kind: "mcp", name: "github", detail: "GitHub", credentialRequired: false, runtime: null }],
        applied: ["mcp:github"],
      }),
      save: () => {},
      forget: id => forgotten.push(id),
    },
  )
  await flush()
  assert.equal(extRefuseSession.state.get().phase, "failed")
  assert.deepEqual(extRefuseSession.state.get().rows, [])
  assert.deepEqual(forgotten, ["agent-1"])
  extRefuseSession.close()
})

test("CallVoiceRow: direct principal switch A -> B re-reads last-call failure with unchanged navigator/kernel/openCalls", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  const kA = kernelOf("k-call-a", "CallA")
  let currentFailure = "Live voice failed for Principal A"
  let historyReads = 0
  const nav = {
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      if ("Call" in req) {
        historyReads += 1
        return {
          Call: {
            result: {
              event: "history",
              calls: [
                {
                  call_id: `c-${historyReads}`,
                  direction: "incoming",
                  number: "+12025550123",
                  state: "ended",
                  handler: { kind: "agent", instruction: "Answer" },
                  started_at_ms: 1000,
                  answered_at_ms: 1100,
                  voice_fallback: currentFailure,
                },
              ],
            },
          },
        }
      }
      if ("GetCredentialVaultStatus" in req) {
        return { CredentialVaultStatus: { status: { unlocked: true, path: "/vault", awaiting_passphrase: false } } }
      }
      const cmd = (req.Voice as { readonly command?: { readonly op?: string } } | undefined)?.command
      if (cmd?.op === "capabilities") {
        return { Voice: { result: { providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["duplex"], configured: true }] } } }
      }
      if (cmd?.op === "status") {
        return { Voice: { result: { status: { live_voice: { mode: "auto", provider: "openai", voice: null } } } } }
      }
      return {}
    },
  } as unknown as import("@chariox/terminal-domain").Navigator

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  const readCallVoiceNote = async () => {
    const trigger = el.querySelector<HTMLButtonElement>("[data-call-agent-voice]")
    assert.ok(trigger, "CallVoiceRow trigger renders")
    await act(async () => trigger.click())
    const text = document.querySelector("[data-call-agent-voice-note]")?.textContent ?? ""
    await act(async () => {
      document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
    })
    return text
  }

  await act(async () => root.render(
    <DataProvider store={store}>
      <CallVoiceRow navigator={nav} kernelId={kA.id} openCalls={0} />
    </DataProvider>,
  ))
  await flush()
  assert.match(await readCallVoiceNote(), /Live voice failed for Principal A/, "Principal A's last-call failure renders in the CallVoiceRow choice menu")
  const readsBeforeSwitch = historyReads

  // Direct principal switch A -> B with same mounted CallVoiceRow (unchanged navigator, kernelId, openCalls).
  currentFailure = "Live voice failed for Principal B"
  await act(async () => { store.settlePrincipal("user-b") })
  await flush()
  assert.ok(historyReads > readsBeforeSwitch, "direct principal switch must re-read last-call failure for Principal B")
  const noteAfterSwitch = await readCallVoiceNote()
  assert.match(noteAfterSwitch, /Live voice failed for Principal B/, "Principal B's last-call failure renders without remount")
  assert.doesNotMatch(noteAfterSwitch, /Live voice failed for Principal A/, "Principal A's failure is cleared")
})
