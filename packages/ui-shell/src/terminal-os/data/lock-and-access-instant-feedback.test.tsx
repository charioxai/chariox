// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600 (Priority 3 & 4): Lock screen setting toggles and External agent access revocations
// react immediately without waiting on slow machines, compose concurrently, roll back cleanly on
// refusal, and keep owner voice status warm on reopen.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  deviceLockResource,
  kernelAccessGrantsResource,
  type DeviceLockState,
  type ExternalAgentAccessGrantRecord,
  type KernelAccessGrantsService,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { ActionNoticeProvider, DataProvider } from "./data-context.js"
import { useAgentAccess } from "./use-agent-access.js"
import { useDeviceLock, useOwnerVoiceRecorded, type DeviceLockController } from "./use-device-lock.js"

await decodeWindowResources()

const k1 = "k-lock-1" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 15)) })

test("row 1600: useDeviceLock toggles apply optimistically without busy lockout, compose concurrently, and roll back individually", async t => {
  const store = createDataStore({ principal: "user-1", persistence: null })
  const baseLock: DeviceLockState = {
    pin_configured: true,
    pin_length: 4,
    locked: false,
    chariox_locked: false,
    shell_locked: false,
    screen_blanked: false,
    auto_lock_secs: 300,
    failed_attempts: 0,
    enforced_for_client: true,
    talk_while_locked: false,
    hey_phone_while_locked: false,
  }
  store.put(deviceLockResource, k1, undefined, baseLock)

  const pending: Record<string, { resolve: (v: unknown) => void; reject: (e: unknown) => void }> = {}
  const notices: string[] = []
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel(_id: KernelId, request: Record<string, unknown>) {
      const cmd = (request.Device as { command?: { action?: string } } | undefined)?.command
      const action = cmd?.action ?? "unknown"
      return new Promise((resolve, reject) => { pending[action] = { resolve, reject } })
    },
  } as unknown as Navigator

  let ctrl: DeviceLockController | null = null
  function Probe() {
    ctrl = useDeviceLock(navigator, k1, true)
    return (
      <div
        data-busy={String(ctrl.busy)}
        data-talk={String(ctrl.state?.talk_while_locked ?? false)}
        data-hey={String(ctrl.state?.hey_phone_while_locked ?? false)}
        data-autolock={String(ctrl.state?.auto_lock_secs ?? 0)}
      />
    )
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  await act(async () => root.render(
    <ActionNoticeProvider notify={msg => notices.push(msg)}>
      <DataProvider store={store}><Probe /></DataProvider>
    </ActionNoticeProvider>,
  ))
  assert.equal(ctrl!.state?.talk_while_locked, false)
  assert.equal(ctrl!.state?.auto_lock_secs, 300)

  // 1. Toggle Talk while locked AND Auto-lock concurrently while kernel is stalled:
  //    both must appear synchronously on Frame 1 and busy must stay false so controls stay interactive.
  let talkPromise!: ReturnType<DeviceLockController["setTalkWhileLocked"]>
  let autoPromise!: ReturnType<DeviceLockController["setAutoLock"]>
  await act(async () => {
    talkPromise = ctrl!.setTalkWhileLocked(true)
    autoPromise = ctrl!.setAutoLock(60)
  })
  assert.equal(ctrl!.state?.talk_while_locked, true, "Talk while locked must flip immediately before kernel replies")
  assert.equal(ctrl!.state?.auto_lock_secs, 60, "Auto-lock must update immediately before kernel replies")
  assert.equal(ctrl!.busy, false, "optimistic lock settings must not lock out other controls with global busy")

  // 2. Auto-lock refuses while Talk while locked is still pending:
  //    ONLY auto_lock_secs rolls back to 300; talk_while_locked stays true!
  let autoResult!: Awaited<typeof autoPromise>
  await act(async () => {
    pending.set_auto_lock!.reject(new Error("permission denied"))
    autoResult = await autoPromise
  })
  assert.equal(autoResult.ok, false)
  assert.equal(ctrl!.state?.auto_lock_secs, 300, "refused Auto-lock must roll back to 300")
  assert.equal(ctrl!.state?.talk_while_locked, true, "in-flight Talk while locked must remain predicted after sibling refusal")
  assert.ok(notices.length >= 1, "refused change must surface a visible rollback notice")

  // 3. Talk while locked confirms: state commits talk_while_locked: true.
  let talkResult!: Awaited<typeof talkPromise>
  await act(async () => {
    pending.set_talk_while_locked!.resolve({
      Device: { result: { op: "lock", lock: { ...baseLock, talk_while_locked: true } } },
    })
    talkResult = await talkPromise
  })
  assert.equal(talkResult.ok, true)
  assert.equal(ctrl!.state?.talk_while_locked, true)
  assert.equal(ctrl!.state?.auto_lock_secs, 300)
})

test("row 1600: useOwnerVoiceRecorded renders cached voice-print state on Frame 1 on reopen", async t => {
  let stall = false
  const navigator = {
    requestKernel() {
      if (stall) return new Promise(() => {})
      return Promise.resolve({
        Voice: { result: { status: { owner_voice: { recorded_at_ms: 1700000000000 } } } },
      })
    },
  } as unknown as Navigator

  let recorded = false
  function Probe({ nav }: { readonly nav: Navigator }) {
    recorded = useOwnerVoiceRecorded(nav, k1)
    return <div data-recorded={String(recorded)} />
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  await act(async () => root.render(<Probe nav={navigator} />))
  await flush()
  assert.equal(recorded, true)

  // Unmount, stall kernel, reopen with same navigator: must be true synchronously on Frame 1.
  await act(async () => root.render(<div />))
  stall = true
  await act(async () => root.render(<Probe nav={navigator} />))
  assert.equal(recorded, true, "reopening Lock screen must render cached owner voice print on Frame 1")

  // Different navigator session must NOT inherit cached value.
  const otherNav = { requestKernel: () => new Promise(() => {}) } as unknown as Navigator
  await act(async () => root.render(<div />))
  await act(async () => root.render(<Probe nav={otherNav} />))
  assert.equal(recorded, false, "separate navigator must not inherit cached owner voice print")
})

test("row 1600: useOwnerVoiceRecorded clears cache on DataStore.purge / settlePrincipal and drops late Account A replies on same navigator", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  let resolveLateAccountA!: (reply: unknown) => void
  let callIndex = 0
  const sharedNavigator = {
    data: store,
    requestKernel() {
      callIndex += 1
      if (callIndex === 1) {
        return Promise.resolve({
          Voice: { result: { status: { owner_voice: { recorded_at_ms: 1700000000000 } } } },
        })
      }
      if (callIndex === 2) {
        return new Promise(resolve => { resolveLateAccountA = resolve })
      }
      return new Promise(() => {})
    },
  } as unknown as Navigator

  let recorded = false
  function Probe() {
    recorded = useOwnerVoiceRecorded(sharedNavigator, k1)
    return <div data-recorded={String(recorded)} />
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  // 1. Account A warms the cache and starts a second in-flight Voice.status request.
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  await flush()
  assert.equal(recorded, true)

  await act(async () => root.render(<div />))
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.equal(recorded, true, "same account reopen sees warm voice-print cache")

  // 2. Sign out / switch to Account B on the SAME navigator & DataStore while Account A's 2nd reply is in flight.
  await act(async () => root.render(<div />))
  store.purge()
  store.settlePrincipal("user-b")

  // 3. Late Account A reply arrives after retirement: must NOT poison Account B's cache.
  resolveLateAccountA({
    Voice: { result: { status: { owner_voice: { recorded_at_ms: 1700000000000 } } } },
  })
  await flush()

  // 4. Account B opens Lock screen while stalled: must start false (never Account A's voice-print state).
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.equal(recorded, false, "Account B must not inherit Account A's cached or late owner voice print")
})

test("row 1600: useAgentAccess revokes grants optimistically on Frame 1, fences stale polls, and rolls back on refusal", async t => {
  const store = createDataStore({ principal: "user-1", persistence: null })
  const grant1: ExternalAgentAccessGrantRecord = {
    grantId: "g-1",
    holderExecutable: "/usr/bin/codex",
    holderHarness: "codex",
    holderPid: 101,
    term: "until_holder_exits",
    expiresAtMs: null,
    covered: [],
  } as unknown as ExternalAgentAccessGrantRecord
  const grant2: ExternalAgentAccessGrantRecord = {
    grantId: "g-2",
    holderExecutable: "/usr/bin/claude",
    holderHarness: "claude",
    holderPid: 202,
    term: "until_holder_exits",
    expiresAtMs: null,
    covered: [],
  } as unknown as ExternalAgentAccessGrantRecord
  store.put(kernelAccessGrantsResource, k1, undefined, [grant1, grant2])

  const kernel = {
    id: k1,
    name: "Workstation",
    availability: { listed: true, state: "ready" },
    connectivity: { state: "connected", protocol: 1080 },
    projects: [],
  } as unknown as OutlineKernel

  let resolvePoll!: (rows: readonly ExternalAgentAccessGrantRecord[]) => void
  let resolveRevoke!: () => void
  let rejectRevoke!: (err: Error) => void
  let listCalls = 0
  const service: KernelAccessGrantsService = {
    list: () => {
      listCalls += 1
      if (listCalls === 1) return new Promise(resolve => { resolvePoll = resolve })
      return Promise.resolve([grant2])
    },
    revoke: () => new Promise<void>((resolve, reject) => { resolveRevoke = resolve; rejectRevoke = reject }),
  } as unknown as KernelAccessGrantsService

  let latest: ReturnType<typeof useAgentAccess> | null = null
  function Probe() {
    latest = useAgentAccess([kernel], service, 0)
    return <div data-count={String(latest.grants.length)} />
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.equal(latest!.grants.length, 2)

  // 1. Click Revoke on g-1 while service.revoke is stalled: g-1 must vanish immediately on Frame 1!
  let revokePromise!: Promise<boolean>
  await act(async () => { revokePromise = latest!.revoke(k1, "g-1", "Codex") })
  assert.deepEqual(latest!.grants.map(g => g.grantId), ["g-2"], "revoked grant must disappear immediately on Frame 1")

  // 2. Stale background poll started before Revoke resolves with [grant1, grant2]: must NOT resurrect g-1!
  await act(async () => { resolvePoll([grant1, grant2]) })
  await flush()
  assert.deepEqual(latest!.grants.map(g => g.grantId), ["g-2"], "stale poll must not resurrect optimistically revoked grant")

  // 3. Refusal rolls back g-1 and sets revokeFailure.
  await act(async () => {
    rejectRevoke(new Error("machine refused"))
    await revokePromise
  })
  assert.deepEqual(latest!.grants.map(g => g.grantId), ["g-1", "g-2"], "refused revoke must restore grant row")
  assert.match(latest!.revokeFailure ?? "", /Could not revoke Codex/)

  // 4. Revoke all removes all grants immediately and confirms cleanly.
  let revokeAllPromise!: Promise<boolean>
  await act(async () => { revokeAllPromise = latest!.revoke(k1, null, "all grants") })
  assert.equal(latest!.grants.length, 0, "Revoke all must clear all grants on Frame 1")
  service.list = async () => []
  await act(async () => {
    resolveRevoke()
    await revokeAllPromise
  })
  assert.equal(latest!.grants.length, 0)
})
