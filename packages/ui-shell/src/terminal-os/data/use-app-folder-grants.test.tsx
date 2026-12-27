// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600 (Priority 3): App folder grant revoke and request decline react on Frame 1,
// compose concurrently without global busy lockout, fence stale list reads, and roll back cleanly on refusal.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  type AppFolderGrantsState,
  type KernelId,
  type Navigator,
} from "@chariox/terminal-domain"
import { appFolderGrantsResource } from "@chariox/terminal-domain/dist/data/app-folder-grants-resource.js"
import { ActionNoticeProvider, DataProvider } from "./data-context.js"
import { useAppFolderGrants } from "./use-app-folder-grants.js"

await decodeWindowResources()

const k1 = "k-folder-1" as KernelId
const inst1 = "inst-notes"
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 15)) })

test("row 1600: useAppFolderGrants revoke and decline apply optimistically, compose concurrently, fence stale refreshes, and roll back individually", async t => {
  const store = createDataStore({ principal: "user-1", persistence: null })
  const initial: AppFolderGrantsState = {
    grants: [
      {
        grantId: "grant-1",
        label: "Notes",
        displayPath: "~/Notes",
        accessMode: "read_only",
        status: "active",
        grantedAtMs: 1_700_000_000_000,
        pinnedIdentityValid: true,
      },
      {
        grantId: "grant-2",
        label: "Docs",
        displayPath: "~/Docs",
        accessMode: "read_write",
        status: "active",
        grantedAtMs: 1_700_000_001_000,
        pinnedIdentityValid: true,
      },
    ],
    pendingRequests: [
      {
        operationId: "op-1",
        reason: "Access project folder",
        requestedMode: "read_only",
        requestedAtMs: 1_700_000_002_000,
      },
    ],
  }
  store.put(appFolderGrantsResource, k1, { installationId: inst1 }, initial)

  let resolveList!: (v: unknown) => void
  let resolveRevoke!: (v: unknown) => void
  let rejectDecline!: (e: Error) => void
  const notices: string[] = []
  const navigator = {
    requestKernel(_id: KernelId, request: Record<string, unknown>) {
      if ("ListAppFolderGrants" in request) return new Promise(resolve => { resolveList = resolve })
      if ("RevokeAppFolderGrant" in request) return new Promise(resolve => { resolveRevoke = resolve })
      if ("DeclineAppFolderRequest" in request) return new Promise((_resolve, reject) => { rejectDecline = reject })
      return Promise.resolve({})
    },
  } as unknown as Pick<Navigator, "requestKernel">

  let hook: ReturnType<typeof useAppFolderGrants> | null = null
  function Probe() {
    hook = useAppFolderGrants(navigator, k1, inst1)
    return <div data-grants={String(hook.state.grants.length)} data-pending={String(hook.state.pendingRequests.length)} />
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
  assert.equal(hook!.state.grants.length, 2)
  assert.equal(hook!.state.pendingRequests.length, 1)

  // Start a slow background refresh before user acts.
  let refreshPromise!: Promise<boolean>
  await act(async () => { refreshPromise = hook!.refresh() })

  // 1. Click Revoke on grant-1 AND Decline on op-1 concurrently while kernel is stalled:
  //    both must vanish immediately on Frame 1 and busy must stay false.
  let revokePromise!: Promise<boolean>
  let declinePromise!: Promise<boolean>
  await act(async () => {
    revokePromise = hook!.revokeFolderGrant("grant-1")
    declinePromise = hook!.declineFolderRequest("op-1")
  })
  assert.deepEqual(hook!.state.grants.map(g => g.grantId), ["grant-2"], "revoked grant must disappear immediately on Frame 1")
  assert.deepEqual(hook!.state.pendingRequests.map(r => r.operationId), [], "declined request must disappear immediately on Frame 1")
  assert.equal(hook!.busy, false, "optimistic revoke/decline must not disable the whole panel with busy")

  // 2. Stale background refresh resolves with pre-mutation list: must NOT resurrect grant-1 or op-1.
  await act(async () => {
    resolveList({
      AppFolderGrantsListed: {
        grants: initial.grants,
        pending_requests: initial.pendingRequests,
      },
    })
    await refreshPromise
  })
  assert.deepEqual(hook!.state.grants.map(g => g.grantId), ["grant-2"], "stale refresh must not resurrect revoked grant")
  assert.deepEqual(hook!.state.pendingRequests.map(r => r.operationId), [], "stale refresh must not resurrect declined request")

  // 3. Decline refuses while Revoke is still in flight:
  //    ONLY op-1 rolls back; grant-1 stays optimistically removed!
  let declineOk!: boolean
  await act(async () => {
    rejectDecline(new Error("machine offline"))
    declineOk = await declinePromise
  })
  assert.equal(declineOk, false)
  assert.deepEqual(hook!.state.pendingRequests.map(r => r.operationId), ["op-1"], "refused decline must restore pending request")
  assert.deepEqual(hook!.state.grants.map(g => g.grantId), ["grant-2"], "sibling revoke must remain predicted after decline refusal")
  assert.ok(notices.length >= 1, "refused decline must emit rollback notice")

  // 4. Unmount panel before Revoke resolves, then confirm Revoke: reopen must NOT resurrect grant-1.
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  let revokeOk!: boolean
  await act(async () => {
    resolveRevoke({ AppFolderGrantRevoked: { grant_id: "grant-1" } })
    revokeOk = await revokePromise
  })
  assert.equal(revokeOk, true)
  await flush()
  await act(async () => root.render(
    <ActionNoticeProvider notify={msg => notices.push(msg)}>
      <DataProvider store={store}><Probe /></DataProvider>
    </ActionNoticeProvider>,
  ))
  assert.deepEqual(hook!.state.grants.map(g => g.grantId), ["grant-2"], "reopening after mid-unmount revoke must keep grant-1 removed")
})
