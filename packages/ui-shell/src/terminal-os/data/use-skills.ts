// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { plainKernelFailure, skillsCatalogResource, type KernelId, type NativeSkillDetails, type Navigator, type RepositoryListing, type SkillCatalogAction, type SkillCatalogMutation, type SkillCatalogView, type SkillLoadRecord, type SkillPreview, type SkillProjection, type SkillScope, type SkillSelection } from "@chariox/terminal-domain"
import { previewSkillChange, publishSkillChange, readNativeSkill, readSkillCatalog, readSkillDetail, readSkillLoads, resolveRepository, resolveRepositoryUpdate, skillsRuntimeAvailable, skillsSend } from "@chariox/terminal-domain/skills"
import { reportBackgroundReadError, reportUiError } from "../ui-error.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"

/** The catalog is the kernel's list for one Project and one agent (whose provider's own skills it names); the Room's session carries the load history. */
export interface SkillsTarget {
  readonly kernelId: KernelId
  readonly projectId: string | null
  readonly agentId: string | null
  readonly sessionId: string | null
}

/** `missing`: the kernel is up but lists no Skills service; protocol support alone does not mean one runs. */
export type SkillsRuntime = "checking" | "ready" | "missing"

const catalogPollMs = 30_000
const noopSubscribe = () => () => {}

/**
 * Whether this kernel's connection is currently ready for Skills RPCs.
 * Test navigators without a `kernels` store are treated as ready.
 */
function useKernelLinkReady(navigator: Navigator, kernelId: KernelId | null): boolean {
  const kernels = navigator.kernels
  const subscribe = useCallback(
    (listener: () => void) => (kernels ? kernels.subscribe(listener) : noopSubscribe()),
    [kernels],
  )
  const snapshot = useCallback(() => {
    if (!kernelId) return false
    if (!kernels) return true
    return kernels.get().byId[kernelId]?.link?.state === "ready"
  }, [kernels, kernelId])
  return useSyncExternalStore(subscribe, snapshot, snapshot)
}

/**
 * The Skills catalog of a target, remembered between visits. It is read while `active` and connected, again every half minute, at once when the kernel
 * announces a change on a Room session, and after this client's own change. Older answers than the one shown never replace it.
 */
export function useSkillsCatalog(navigator: Navigator, target: SkillsTarget | null, active: boolean) {
  const store = useDataStore()
  const kernelId = target?.kernelId ?? null
  const kernelReady = useKernelLinkReady(navigator, kernelId)
  const params = useMemo(() => ({ projectId: target?.projectId ?? null, agentId: target?.agentId ?? null }), [target?.projectId, target?.agentId])
  const view = useResource(skillsCatalogResource, kernelId, params)
  const [runtime, setRuntime] = useState<SkillsRuntime>("checking")
  const [loadError, setLoadError] = useState(false)
  const read = useRef<() => Promise<void>>(async () => {})
  useEffect(() => { setRuntime("checking"); setLoadError(false) }, [kernelId, params])
  useEffect(() => {
    if (!active || !kernelId || !kernelReady) return
    let live = true
    let runtimeReady = false
    const send = skillsSend(navigator, kernelId)
    const load = async () => {
      let catalog: SkillCatalogView
      if (runtimeReady) {
        catalog = await readSkillCatalog(send, params.projectId, params.agentId)
      } else {
        // Check runtime capability and read the catalog in parallel so the first visit takes one round-trip.
        const [available, outcome] = await Promise.all([
          skillsRuntimeAvailable(navigator, kernelId),
          readSkillCatalog(send, params.projectId, params.agentId).then(
            value => ({ ok: true as const, value }),
            error => ({ ok: false as const, error }),
          ),
        ])
        if (!available) { if (live) { setRuntime("missing"); setLoadError(false) } return pollDone }
        runtimeReady = true
        if (!outcome.ok) throw outcome.error
        catalog = outcome.value
      }
      if (!live) return
      const held = store.view(skillsCatalogResource, kernelId, params)
      setRuntime("ready")
      setLoadError(false)
      if (held.state === "data" && held.data.revision > catalog.revision) return
      store.put(skillsCatalogResource, kernelId, params, catalog)
    }
    const runRead = async (rethrow: boolean) => {
      try {
        await load()
      } catch (error) {
        if (live) setLoadError(true)
        reportBackgroundReadError("skills.catalog", error)
        if (rethrow) throw error
      }
    }
    read.current = async () => {
      if (live) setLoadError(false)
      await runRead(false)
    }
    const stop = pollWhileVisible(() => runRead(true), { intervalMs: catalogPollMs })
    const stopEvents = navigator.onSkillsChanged((changed, change) => { if (changed === kernelId && change.kind === "changed") void runRead(false) })
    return () => { live = false; read.current = async () => {}; stop(); stopEvents() }
  }, [navigator, store, kernelId, kernelReady, params, active])
  const reload = useCallback(() => read.current(), [])
  const retry = useCallback(() => { setLoadError(false); return read.current() }, [])
  return { catalog: view.state === "data" ? view.data : null, runtime, loadError: view.state !== "data" && loadError, reload, retry }
}

/** Which skills the kernel loaded into this agent's turns, read when the window opens (once connected), on reconnect, and when the kernel says one was loaded. */
export function useSkillLoads(navigator: Navigator, target: SkillsTarget, active: boolean): readonly SkillLoadRecord[] {
  const kernelReady = useKernelLinkReady(navigator, target.kernelId)
  const [loads, setLoads] = useState<readonly SkillLoadRecord[]>([])
  const targetKey = JSON.stringify([target.kernelId, target.sessionId, target.agentId])
  useEffect(() => { setLoads([]) }, [targetKey])
  useEffect(() => {
    if (!active || !target.sessionId || !target.agentId) { setLoads([]); return }
    if (!kernelReady) return
    let live = true
    const sessionId = target.sessionId, agentId = target.agentId
    const load = () => readSkillLoads(skillsSend(navigator, target.kernelId), sessionId, agentId).then(records => { if (live) setLoads(records) }, error => reportBackgroundReadError("skills.loads", error))
    void load()
    const stop = navigator.onSkillsChanged((kernelId, change) => { if (kernelId === target.kernelId && change.kind === "loaded" && change.record.session_id === sessionId) void load() })
    return () => { live = false; stop() }
  }, [navigator, target.kernelId, target.sessionId, target.agentId, active, kernelReady])
  return loads
}

export type SkillDetailView = { readonly kind: "installed"; readonly skill: SkillProjection; readonly body: string } | { readonly kind: "provider"; readonly details: NativeSkillDetails }
export interface SkillReview { readonly mutation: SkillCatalogMutation; readonly preview: SkillPreview }

/**
 * What the window does with the catalog: look at one skill, look at a repository, and change skills in two steps (the kernel previews what a change touches, then
 * the person confirms it). A refusal is the answer to the person's own action, so it is kept as a line the window shows; a new action clears it.
 */
export function useSkillsManagement(navigator: Navigator, target: SkillsTarget, catalog: SkillCatalogView | null, reload: () => Promise<void>) {
  const send = useMemo(() => skillsSend(navigator, target.kernelId), [navigator, target.kernelId])
  const [detail, setDetail] = useState<SkillDetailView | null>(null)
  const [review, setReview] = useState<SkillReview | null>(null)
  const [repository, setRepository] = useState<RepositoryListing | null>(null)
  const [message, setMessage] = useState("")
  const [busy, setBusy] = useState(false)
  const generation = useRef(0)
  const targetKey = JSON.stringify([target.kernelId, target.projectId, target.agentId])
  // A new target retires everything staged for the old one: a review of another Project's change is never confirmable here.
  useEffect(() => { generation.current++; setDetail(null); setReview(null); setRepository(null); setMessage(""); setBusy(false) }, [targetKey])
  const run = async (name: string, work: (current: () => boolean) => Promise<void>) => {
    const mine = ++generation.current
    const current = () => mine === generation.current
    setBusy(true); setMessage("")
    try { await work(current) }
    catch (error) { reportUiError(name, error); if (current()) { setMessage(plainKernelFailure(error instanceof Error ? error.message : String(error))); setReview(null) } }
    finally { if (current()) setBusy(false) }
  }
  return {
    detail, review, repository, message, busy,
    inspect: (skillId: string) => run("skills.inspect", async current => { const found = await readSkillDetail(send, skillId, target.projectId); if (current()) setDetail({ kind: "installed", skill: found.skill, body: found.body }) }),
    inspectProvider: (selection: SkillSelection) => run("skills.inspect-provider", async current => {
      const details = await readNativeSkill(send, target.agentId, selection)
      if (current()) setDetail({ kind: "provider", details })
    }),
    closeDetail: () => setDetail(null),
    findRepository: (url: string) => run("skills.repository", async current => { setRepository(null); const listing = await resolveRepository(send, url); if (current()) setRepository(listing) }),
    clearRepository: () => setRepository(null),
    stage: (scope: SkillScope, actions: SkillCatalogAction[]) => run("skills.preview", async current => {
      if (!catalog) throw new Error("The skills have not loaded yet. Try again in a moment.")
      const mutation: SkillCatalogMutation = { scope, expected_revision: catalog.revision, actions }
      const preview = await previewSkillChange(send, mutation)
      if (current()) setReview({ mutation, preview })
    }),
    /** The kernel names the change that brings a source-backed package to its repository's current commit; it is previewed like any other change, and an unchanged package says so. */
    updatePackage: (packageId: string) => run("skills.update-package", async current => {
      const update = await resolveRepositoryUpdate(send, packageId)
      if (update.mutation.actions.length === 0) { if (current()) setMessage("This package is up to date."); return }
      const preview = await previewSkillChange(send, update.mutation)
      if (current()) setReview({ mutation: update.mutation, preview })
    }),
    cancelReview: () => setReview(null),
    /** `published` runs the moment the kernel has the change, before the list reloads, so the window can drop the draft it came from without touching one opened since. */
    confirm: (published: () => void) => run("skills.publish", async current => {
      if (!review) return
      await publishSkillChange(send, review.mutation, review.preview.review_receipt)
      if (!current()) return
      published()
      setReview(null)
      await reload()
    }),
  }
}
