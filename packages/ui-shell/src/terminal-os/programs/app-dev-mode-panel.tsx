// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Chariox Desktop App Developer Mode panel (Stage 1 Plan Section 4.4):
// headerless popup/panel (Esc or outside click closes), two font sizes only (--ui-text & <small>),
// reading kernel state strictly through `useAppDevMode` & `useOptionalResource(roomListResource)` (`useResource` / `useAction`).
import { memo, useEffect, useRef, useState, type FormEvent } from "react"
import { roomListResource, type KernelId, type Navigator } from "@chariox/terminal-domain"

import { useAppDevMode, type RemoteDevPackPayload } from "../data/use-app-dev-mode.js"
import { useOptionalResource } from "../data/use-resource.js"
import { Icon } from "../icon.js"

const formatJson = (value: unknown) => {
  try { return JSON.stringify(value, null, 2) } catch { return "" }
}

export interface RemoteDevFolderWatchHandle {
  /** Optional startup promise rejecting if folder validation or watcher startup failed. */
  readonly ready?: Promise<void>
  close(): void
}

export const AppDevModePanel = memo(function AppDevModePanel({
  navigator,
  kernelId,
  roomId,
  installationId,
  viewTargetId,
  onClose,
  onHotReload,
  onPackRemoteFolder,
  onReadSignedPackage,
  onWatchRemoteFolder,
  followDelayMs,
  maxFollowSteps,
}: {
  readonly navigator: Pick<Navigator, "requestKernel">
  readonly kernelId: KernelId
  /** Originating Room ID for this App window; when null (launched from Desktop), owner chooses a Room explicitly. */
  readonly roomId: string | null
  readonly installationId?: string
  /** Mounted App view target ID sent to `InspectAppView` so Inspect always targets this window. */
  readonly viewTargetId?: string
  readonly onClose: () => void
  readonly onHotReload?: (generation: string, committedInstallationId?: string | null, targetRoomId?: string | null) => void
  /** Optional Desktop local host callback that packs a client-side developer folder for a hosted/remote kernel. */
  readonly onPackRemoteFolder?: (directory: string) => Promise<RemoteDevPackPayload>
  /** Optional Desktop local host callback that reads an already-signed `.cxapp` release package for Register. */
  readonly onReadSignedPackage?: (packagePath: string) => Promise<RemoteDevPackPayload>
  /** Optional Desktop local host folder watcher for live remote pushes; cleanly stopped on unmount or disable. */
  readonly onWatchRemoteFolder?: (
    directory: string,
    onPush: (packed: RemoteDevPackPayload) => Promise<void>,
    onError?: (error: Error, info?: { readonly fatal?: boolean }) => void,
  ) => RemoteDevFolderWatchHandle
  readonly followDelayMs?: number
  readonly maxFollowSteps?: number
}) {
  const panelRef = useRef<HTMLElement | null>(null)
  const roomList = useOptionalResource(roomListResource, kernelId, undefined)
  const rooms = roomList.state === "data" ? roomList.data.sessions : []
  const [chosenRoomId, setChosenRoomId] = useState<string>(roomId ?? "")
  useEffect(() => {
    if (roomId) setChosenRoomId(roomId)
  }, [roomId])
  const effectiveRoomId = chosenRoomId || roomId || ""
  const dev = useAppDevMode(navigator, kernelId, effectiveRoomId, { installationId, onHotReload, followDelayMs, maxFollowSteps })
  const { state } = dev
  const [watching, setWatching] = useState(false)
  const pushRemoteRef = useRef(dev.pushRemoteBundle.run)
  pushRemoteRef.current = dev.pushRemoteBundle.run
  const lastSubmitOutcomeRef = useRef(dev.lastRemoteSubmitOutcome)
  lastSubmitOutcomeRef.current = dev.lastRemoteSubmitOutcome
  const captureIntentRef = useRef(dev.captureIntent)
  captureIntentRef.current = dev.captureIntent
  const isIntentLiveRef = useRef(dev.isIntentLive)
  isIntentLiveRef.current = dev.isIntentLive
  const reportErrorRef = useRef(dev.reportError)
  reportErrorRef.current = dev.reportError
  const pendingOpRef = useRef(state.pendingOperation)
  pendingOpRef.current = state.pendingOperation
  const watchInFlightRef = useRef(false)
  const queuedWatchBundleRef = useRef<RemoteDevPackPayload | null>(null)
  const drainWatchRef = useRef<(() => Promise<void>) | null>(null)

  // Manage Desktop client-side folder watcher strictly while Dev Mode is enabled AND watching in remote mode;
  // coalesce saves arriving during an active upload OR while a prior operation awaits approval / outlives follow,
  // and revert the Watch toggle + surface errors inline if watch startup fails.
  useEffect(() => {
    const dir = state.directory.trim()
    if (!state.enabled || !watching || state.mode !== "remote" || !effectiveRoomId || !dir || !onWatchRemoteFolder) {
      queuedWatchBundleRef.current = null
      drainWatchRef.current = null
      return
    }
    let active = true
    const failWatch = (error: unknown, info?: { readonly fatal?: boolean }) => {
      if (!active) return
      const fatal = info?.fatal !== false
      if (fatal) {
        queuedWatchBundleRef.current = null
        setWatching(false)
      }
      reportErrorRef.current(error instanceof Error ? error.message : String(error))
    }
    const drain = async (): Promise<void> => {
      if (!active || watchInFlightRef.current) return
      // Do not drop or attempt to overwrite a queued revision while a prior operation awaits approval or follow.
      if (pendingOpRef.current) return
      watchInFlightRef.current = true
      try {
        while (active && queuedWatchBundleRef.current && !pendingOpRef.current) {
          const next = queuedWatchBundleRef.current
          const intent = captureIntentRef.current()
          // Keep queuedWatchBundleRef intact until useAction.run confirms acceptance so a busy/rejected dispatch never drops a saved revision.
          const accepted = await pushRemoteRef.current(next, intent)
          if (!active) break
          if (!accepted) break
          const outcome = lastSubmitOutcomeRef.current()
          if (outcome !== "accepted") {
            // Prior operation is still pending or installation feed is still loading: keep the newest revision queued until its own upload is accepted!
            if (outcome === "pending_prior" || outcome === "deferred") break
            // Only drop if the save itself was invalid/abandoned for the current scope.
            if (queuedWatchBundleRef.current === next) queuedWatchBundleRef.current = null
            break
          }
          if (queuedWatchBundleRef.current === next) {
            queuedWatchBundleRef.current = null
          }
        }
      } finally {
        watchInFlightRef.current = false
      }
    }
    drainWatchRef.current = drain
    let handle: RemoteDevFolderWatchHandle
    try {
      handle = onWatchRemoteFolder(
        dir,
        async packed => {
          if (!active) return
          queuedWatchBundleRef.current = packed
          await drain()
        },
        failWatch,
      )
    } catch (error) {
      failWatch(error)
      return
    }
    if (handle.ready) {
      void handle.ready.catch(failWatch)
    }
    return () => {
      active = false
      drainWatchRef.current = null
      queuedWatchBundleRef.current = null
      handle.close()
    }
  }, [state.enabled, watching, state.mode, state.directory, effectiveRoomId, onWatchRemoteFolder])

  // As soon as pushRemoteBundle, a retained prior operation, or the authoritative installation feed settles, flush any queued watch save!
  useEffect(() => {
    if (!state.pendingOperation && !dev.pushRemoteBundle.busy && dev.installationsReady && queuedWatchBundleRef.current && state.enabled && watching && state.mode === "remote") {
      void drainWatchRef.current?.()
    }
  }, [state.pendingOperation, dev.pushRemoteBundle.busy, dev.installationsReady, state.enabled, watching, state.mode])

  // UI Rule 2: headerless panel; Esc and clicking outside close it.
  useEffect(() => {
    const doc = panelRef.current?.ownerDocument
    if (!doc) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation()
        onClose()
      }
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null
      if (!target || !panelRef.current) return
      if (panelRef.current.contains(target)) return
      if (target instanceof doc.defaultView!.Element && target.closest("[data-action='toggle-app-dev-mode']")) return
      onClose()
    }
    doc.addEventListener("keydown", onKeyDown)
    doc.addEventListener("pointerdown", onPointerDown, { passive: true })
    return () => {
      doc.removeEventListener("keydown", onKeyDown)
      doc.removeEventListener("pointerdown", onPointerDown)
    }
  }, [onClose])

  const submitPush = (event: FormEvent) => {
    event.preventDefault()
    const dir = state.directory.trim()
    if (!dir || !effectiveRoomId) return
    if (state.mode === "remote") {
      if (!onPackRemoteFolder) {
        dev.reportError("Remote folder upload requires Chariox Desktop.")
        return
      }
      // Capture click-time Room, mount, and disableEpoch BEFORE async folder pack so Room switches or Dev Mode off discard stale completions.
      const intent = dev.captureIntent()
      void onPackRemoteFolder(dir).then(
        packed => { if (isIntentLiveRef.current(intent)) void pushRemoteRef.current(packed, intent) },
        error => { if (isIntentLiveRef.current(intent)) reportErrorRef.current(error instanceof Error ? error.message : String(error), intent) },
      )
      return
    }
    void dev.pushLocal.run(dir)
  }

  const inspector = state.inspector
  const canAct = Boolean(effectiveRoomId)
  const inspectTarget = viewTargetId ?? installationId

  return (
    <aside ref={panelRef} className="app-dev-mode-panel" data-app-dev-mode-panel aria-label="App Developer Mode">
      {!roomId || rooms.length > 1 ? (
        <div className="app-dev-mode-row">
          <small className="app-dev-mode-meta">Target Room</small>
          <select
            className="app-view-agent-prompt-input"
            data-dev-room-select
            aria-label="Target Room"
            value={effectiveRoomId}
            onChange={event => setChosenRoomId(event.target.value)}
          >
            {!roomId ? <option value="">Select a Room…</option> : null}
            {rooms.map(room => <option key={room.id} value={room.id}>{room.alias || room.id}</option>)}
          </select>
        </div>
      ) : null}

      <div className="app-dev-mode-row">
        <button
          type="button"
          className={`app-view-footer-btn${state.enabled ? " pressed" : ""}`}
          data-dev-action="toggle-enabled"
          aria-pressed={state.enabled}
          disabled={!canAct}
          onClick={() => {
            const next = !state.enabled
            if (!next) setWatching(false)
            dev.setEnabled(next)
          }}
        >
          <Icon name="code" />
          <span>{state.enabled ? "Dev Mode on" : "Dev Mode off"}</span>
        </button>
        <div className="app-dev-mode-group" role="group" aria-label="Machine target">
          <button
            type="button"
            className={`app-view-footer-btn${state.mode === "local" ? " pressed" : ""}`}
            data-dev-mode-choice="local"
            aria-pressed={state.mode === "local"}
            disabled={!canAct}
            onClick={() => dev.setMode("local")}
          >
            <span>Local</span>
          </button>
          <button
            type="button"
            className={`app-view-footer-btn${state.mode === "remote" ? " pressed" : ""}`}
            data-dev-mode-choice="remote"
            aria-pressed={state.mode === "remote"}
            disabled={!canAct}
            onClick={() => dev.setMode("remote")}
          >
            <span>Remote</span>
          </button>
        </div>
        <small className="app-dev-mode-meta" data-dev-status={state.pushStatus}>
          {state.activeGeneration ? `Gen ${state.activeGeneration} · ${state.pushStatus}` : state.pushStatus}
        </small>
        {state.pendingOperation ? (
          <div className="app-dev-mode-group">
            <button
              type="button"
              className="app-view-footer-btn"
              data-dev-action="resume-pending"
              disabled={!canAct || dev.busy}
              onClick={() => { void dev.resumePending.run() }}
            >
              <span>Check status</span>
            </button>
            {state.pushStatus === "awaiting_approval" ? (
              <button
                type="button"
                className="app-view-footer-btn variant-danger"
                data-dev-action="cancel-pending"
                disabled={!canAct || dev.busy}
                onClick={() => { void dev.cancelPending.run() }}
              >
                <span>Cancel</span>
              </button>
            ) : null}
          </div>
        ) : null}
      </div>

      <form className="app-dev-mode-form" onSubmit={submitPush}>
        <input
          type="text"
          className="app-view-agent-prompt-input"
          data-dev-directory-input
          value={state.directory}
          disabled={!canAct}
          placeholder={state.mode === "remote" ? "Local folder (or .cxapp for Register)…" : "Machine folder path…"}
          aria-label="App source folder"
          onChange={event => dev.setDirectory(event.target.value)}
          onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); onClose() } }}
        />
        <button type="submit" className="app-view-footer-btn variant-primary" data-dev-action="push" disabled={!canAct || !state.directory.trim() || dev.busy}>
          <Icon name="upload" />
          <span>Push</span>
        </button>
        {state.mode === "remote" && onWatchRemoteFolder ? (
          <button
            type="button"
            className={`app-view-footer-btn${watching ? " pressed" : ""}`}
            data-dev-action="toggle-watch"
            aria-pressed={watching}
            disabled={!canAct || !state.directory.trim()}
            onClick={() => {
              const next = !watching
              if (next && !state.enabled) dev.setEnabled(true)
              setWatching(next)
            }}
          >
            <span>{watching ? "Stop watch" : "Watch"}</span>
          </button>
        ) : null}
        <button
          type="button"
          className="app-view-footer-btn"
          data-dev-action="register"
          disabled={!canAct || !state.directory.trim() || dev.busy}
          onClick={() => {
            const pathInput = state.directory.trim()
            if (!pathInput || !effectiveRoomId) return
            const reader = onReadSignedPackage ?? onPackRemoteFolder
            if (reader) {
              const intent = dev.captureIntent()
              void reader(pathInput).then(
                packed => { if (isIntentLiveRef.current(intent)) void dev.registerLocally.run(packed, intent) },
                error => { if (isIntentLiveRef.current(intent)) reportErrorRef.current(error instanceof Error ? error.message : String(error), intent) },
              )
              return
            }
            void dev.registerLocally.run()
          }}
        >
          <span>Register .cxapp</span>
        </button>
      </form>

      {state.mode === "remote" && !onPackRemoteFolder ? (
        <small className="app-dev-mode-meta" data-dev-desktop-required>
          Remote folder pack and live watch require Chariox Desktop.
        </small>
      ) : null}

      {state.buildErrors.length > 0 ? (
        <ul className="app-dev-mode-errors" data-dev-build-errors aria-label="Build diagnostics">
          {state.buildErrors.map((line, index) => <li key={index}><small>{line}</small></li>)}
        </ul>
      ) : null}

      <div className="app-dev-mode-inspector" data-dev-inspector>
        <div className="app-dev-mode-row">
          <span>As the agent sees it</span>
          <button
            type="button"
            className="app-view-footer-btn"
            data-dev-action="inspect"
            disabled={!canAct || dev.busy}
            onClick={() => { void dev.refreshInspector.run(inspectTarget) }}
          >
            <Icon name="search" />
            <span>Inspect</span>
          </button>
        </div>
        {inspector ? (
          <div className="app-dev-mode-sections">
            <div className="app-dev-mode-section" data-dev-actions>
              <small>Actions ({inspector.uiActions.length})</small>
              {inspector.uiActions.map(action => (
                <div key={action.name} className="app-dev-mode-item" data-dev-ui-action={action.name}>
                  <span>{action.name}</span>
                  <small>{action.effect}</small>
                </div>
              ))}
            </div>
            <div className="app-dev-mode-section" data-dev-registrations>
              <small>Registrations ({inspector.registrations?.length ?? 0})</small>
              {(inspector.registrations ?? []).map((reg, index) => (
                <div key={`${reg.kind}:${reg.id ?? reg.action ?? index}`} className="app-dev-mode-item" data-dev-registration={reg.id ?? reg.action ?? reg.kind}>
                  <span>{reg.action ?? reg.id ?? reg.kind}</span>
                  <small>{reg.summary ?? reg.kind}</small>
                </div>
              ))}
            </div>
            <div className="app-dev-mode-section" data-dev-snapshot>
              <small>
                State{inspector.stateOk === false ? " · error" : inspector.stateOk === true ? " · ok" : ""}{inspector.changeCursor ? ` · cursor ${inspector.changeCursor}` : ""}
              </small>
              {inspector.stateError ? <small data-dev-state-error>{inspector.stateError}</small> : null}
              <pre className="app-dev-mode-code">{formatJson(inspector.snapshot)}</pre>
            </div>
            <div className="app-dev-mode-section" data-dev-warnings>
              <small>Warnings ({inspector.warnings?.length ?? 0})</small>
              {(inspector.warnings ?? []).map((warning, index) => (
                <div key={`${warning.code}:${index}`} className="app-dev-mode-item" data-dev-warning={warning.code}>
                  <span>{warning.code}</span>
                  <small>{warning.message}</small>
                </div>
              ))}
            </div>
            {inspector.tools.length > 0 ? (
              <div className="app-dev-mode-section" data-dev-tools>
                <small>Tools ({inspector.tools.length})</small>
                {inspector.tools.map(tool => (
                  <div key={tool.name} className="app-dev-mode-item" data-dev-tool={tool.name}>
                    <span>{tool.name}</span>
                    {tool.idempotent || inspector.idempotentTools.includes(tool.name) ? <small>idempotent</small> : null}
                    {tool.inputSchema !== undefined ? <pre className="app-dev-mode-code">{formatJson(tool.inputSchema)}</pre> : null}
                  </div>
                ))}
              </div>
            ) : null}
            {inspector.recentEvents.length > 0 ? (
              <div className="app-dev-mode-section" data-dev-events>
                <small>Recent events ({inspector.recentEvents.length})</small>
                {inspector.recentEvents.map(event => (
                  <div key={event.id} className="app-dev-mode-item">
                    <span>{event.kind}</span>
                    <small>{event.summary}</small>
                  </div>
                ))}
              </div>
            ) : null}
          </div>
        ) : (
          <small className="app-dev-mode-meta">Run Inspect to read declared actions, registrations, state, and warnings.</small>
        )}
      </div>
    </aside>
  )
})
