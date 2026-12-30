// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Slices view for Settings -> Slices (machine-wide) and Room -> Slices (highlights slices bound to the Room).
import type { KernelId, Navigator, SliceRecord } from "@chariox/terminal-domain"

import { useSlices, type SliceStart } from "../data/use-slices.js"
import { isSlicesNotSetUpFailure, sliceFailureReason } from "../data/slice-failure.js"
import { Icon } from "../icon.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"
import { usePaneNow } from "../pane-tick.js"
import { useDelayedReveal } from "./files/delayed-loading-mark.js"
import { PlaceholderView } from "./program-window.js"
import { sliceStartFailure, sliceStartSentence } from "./slice-start-progress.js"
import { slicesStyles } from "./slices-styles.js"

const statusLabel: Readonly<Record<SliceRecord["status"], string>> = {
  running: "Running",
  stopped: "Stopped",
  starting: "Starting",
  stopping: "Stopping",
  unhealthy: "Unhealthy",
}

function backendLabel(backend: SliceRecord["backend"]): string {
  return backend === "local_docker" ? "Local Docker" : "SSH Docker"
}

function sliceMetaLine(slice: SliceRecord, roomId?: string): string {
  const parts: string[] = [backendLabel(slice.backend), slice.os]
  if (slice.display_mode) parts.push(slice.display_mode === "headed" ? "Desktop" : "Headless")
  const rooms = slice.session_ids ?? (slice.session_id ? [slice.session_id] : [])
  if (roomId && rooms.includes(roomId)) parts.push("This Room")
  const authCount = slice.provider_auth?.filter(entry => entry.state === "authenticated" || entry.state === "configured").length ?? 0
  if (authCount > 0) parts.push(`${authCount} ${authCount === 1 ? "provider" : "providers"}`)
  if (slice.workspace_id) parts.push(slice.workspace_id)
  return parts.join(" · ")
}

function isStoppable(status: SliceRecord["status"]): boolean {
  return status === "running" || status === "unhealthy"
}

/** The machine keeps the first 500 characters of a failure. */
const KEPT_ERROR_CHARS = 500

/** The last failure in plain words, and the machine's own text for the box below when the words are not that text. */
function lastFailure(slice: SliceRecord, machineName: string | undefined): { readonly text: string; readonly raw: string | null } | null {
  if (!slice.last_error) return null
  const raw = slice.last_error.length >= KEPT_ERROR_CHARS ? `${slice.last_error}…` : slice.last_error
  const reason = sliceFailureReason(slice.last_error, machineName)
  return reason ? { text: reason[0]!.toUpperCase() + reason.slice(1), raw } : { text: raw, raw: null }
}

function SliceStartLine({ start }: { readonly start: SliceStart | undefined }) {
  return <span className="slices-progress slices-sub" data-slice-progress>{sliceStartSentence(start, usePaneNow(true))}</span>
}

export function SlicesWindow({
  navigator,
  kernelId,
  title,
  current,
  roomId,
  cachedKind,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly title: string
  readonly current: boolean
  readonly roomId?: string
  readonly cachedKind?: "settings"
}) {
  const {
    slices,
    loaded,
    loadError,
    refreshing,
    repairing,
    repairError,
    selected,
    inspection,
    pendingById,
    starts,
    refresh,
    repair,
    inspect,
    closeInspection,
    start,
    stop,
    remove,
  } = useSlices(navigator, kernelId, current)

  const ordered = roomId
    ? [...slices].sort((a, b) => {
        const aInRoom = a.session_id === roomId || (a.session_ids?.includes(roomId) ?? false)
        const bInRoom = b.session_id === roomId || (b.session_ids?.includes(roomId) ?? false)
        return Number(bInRoom) - Number(aInRoom)
      })
    : slices

  const machineName = navigator.kernels?.get().byId[kernelId]?.name
  const failure = selected ? lastFailure(selected, machineName) : null
  const selectedPending = selected ? pendingById[selected.id] : undefined
  const selectedStatus: SliceRecord["status"] | null = selected
    ? (selectedPending === "starting" || selectedPending === "stopping" ? selectedPending : selected.status)
    : null
  const isEmpty = loaded && ordered.length === 0
  const showSlicesLoading = useDelayedReveal(ordered.length === 0 && !loadError && !loaded)
  const showLogsLoading = useDelayedReveal(Boolean(selected && inspection?.sliceId === selected.id && inspection.loading))

  return (
    <div className="slices-window" data-slices-window data-slices-ready={loaded ? "true" : "false"} {...(cachedKind ? cachedViewMarks(cachedKind, loaded || loadError !== null) : {})} aria-label={title}>
      <style>{slicesStyles}</style>
      <div className="slices-toolbar">
        <span className="slices-summary slices-sub" data-deferred-loading={ordered.length === 0 && !loadError && !loaded ? "true" : undefined}>
          {ordered.length === 0
            ? loadError ? "Could not load slices" : loaded ? "No slices yet" : showSlicesLoading ? "Loading slices…" : "\u00a0"
            : `${ordered.length} ${ordered.length === 1 ? "slice" : "slices"}`}
        </span>
        <button
          type="button"
          className="slices-button"
          data-slices-refresh
          disabled={refreshing}
          onClick={() => { void refresh() }}
        >
          {refreshing ? "Refreshing…" : "Refresh"}
        </button>
      </div>
      {loadError ? <p className="slices-detail-error" role="alert" data-slices-error>{loadError}</p> : null}

      {isEmpty ? (
        <PlaceholderView
          icon="slices"
          title="No slices yet"
          line="Slices isolate a Room's files, browser, and tools. Create one from New Room."
          data-slices-empty
        />
      ) : (
        <div className="slices-list" role="list" aria-label="Slices">
        {ordered.map(slice => {
          const pending = pendingById[slice.id]
          const effectiveStatus: SliceRecord["status"] =
            pending === "starting" || pending === "stopping" ? pending : slice.status
          const removing = pending === "removing"
          const busy = pending !== undefined || slice.status === "starting" || slice.status === "stopping"
          const stoppable = isStoppable(effectiveStatus)
          const isSelected = selected?.id === slice.id
          const startFailure = pending ? null : sliceStartFailure(slice, machineName)
          return (
            <div
              key={slice.id}
              className="slices-row"
              role="listitem"
              data-slice-row={slice.id}
              data-slice-status={effectiveStatus}
              data-selected={isSelected ? "true" : "false"}
            >
              <button
                type="button"
                className="slices-row-main"
                data-slice-inspect={slice.id}
                aria-expanded={isSelected}
                onClick={() => {
                  if (isSelected) closeInspection()
                  else void inspect(slice.id)
                }}
              >
                <span className="slices-row-head">
                  <Icon name="slices" />
                  <span className="slices-name">{slice.name}</span>
                  <span className="slices-status slices-sub" data-status={effectiveStatus}>
                    {statusLabel[effectiveStatus]}
                  </span>
                </span>
                <span className="slices-meta slices-sub">{sliceMetaLine(slice, roomId)}</span>
                {effectiveStatus === "starting" ? <SliceStartLine start={starts[slice.id]} /> : null}
                {startFailure ? <span className="slices-progress slices-sub" data-slice-start-failure>{startFailure}</span> : null}
                {!isSelected && repairError && isSlicesNotSetUpFailure(slice.last_error) ? (
                  <span className="slices-detail-error" role="alert" data-slice-repair-error>{repairError}</span>
                ) : null}
              </button>
              <div className="slices-row-actions">
                {!isSelected && !pending && isSlicesNotSetUpFailure(slice.last_error) ? (
                  <button
                    type="button"
                    className="slices-button"
                    data-slice-action="repair"
                    data-slice-target={slice.id}
                    disabled={busy || repairing}
                    onClick={() => { void repair(slice.id) }}
                  >
                    {repairing ? "Repairing…" : "Repair"}
                  </button>
                ) : null}
                {effectiveStatus === "unhealthy" ? (
                  <button
                    type="button"
                    className="slices-button"
                    data-slice-action="start"
                    data-slice-target={slice.id}
                    disabled={busy}
                    onClick={() => { void start(slice.id) }}
                  >
                    Start
                  </button>
                ) : null}
                <button
                  type="button"
                  className="slices-button"
                  data-slice-action={stoppable ? "stop" : "start"}
                  data-slice-target={slice.id}
                  disabled={busy}
                  onClick={() => {
                    if (stoppable) void stop(slice.id)
                    else void start(slice.id)
                  }}
                >
                  {effectiveStatus === "starting"
                    ? "Starting…"
                    : effectiveStatus === "stopping"
                      ? "Stopping…"
                      : stoppable
                        ? "Stop"
                        : "Start"}
                </button>
                <button
                  type="button"
                  className="slices-button slices-button-danger"
                  data-slice-action="remove"
                  data-slice-target={slice.id}
                  disabled={busy}
                  onClick={() => { void remove(slice.id) }}
                >
                  {removing ? "Removing…" : "Remove"}
                </button>
              </div>
            </div>
          )
        })}
        </div>
      )}

      {selected ? (
        <section className="slices-detail" data-slice-detail={selected.id} aria-label={`Inspect ${selected.name}`}>
          <div className="slices-detail-head">
            <span className="slices-row-head">
              <Icon name="slices" />
              <span className="slices-name">{selected.name}</span>
              <span className="slices-status slices-sub" data-status={selectedStatus ?? selected.status}>
                {statusLabel[selectedStatus ?? selected.status]}
              </span>
            </span>
            <div className="slices-row-actions">
              <button
                type="button"
                className="slices-button"
                data-slice-detail-refresh
                onClick={() => { void inspect(selected.id) }}
              >
                Reload logs
              </button>
              <button
                type="button"
                className="slices-button"
                data-slice-detail-close
                onClick={closeInspection}
              >
                Hide
              </button>
            </div>
          </div>

          <dl className="slices-detail-grid">
            <div className="slices-detail-item">
              <dt className="slices-detail-label slices-sub">Slice ID</dt>
              <dd className="slices-detail-value" title={selected.id}>{selected.id}</dd>
            </div>
            <div className="slices-detail-item">
              <dt className="slices-detail-label slices-sub">Backend</dt>
              <dd className="slices-detail-value">{backendLabel(selected.backend)} ({selected.os})</dd>
            </div>
            <div className="slices-detail-item">
              <dt className="slices-detail-label slices-sub">Display</dt>
              <dd className="slices-detail-value">{selected.display_mode === "headed" ? "Desktop" : "Headless"}</dd>
            </div>
            {selected.workspace_id ? (
              <div className="slices-detail-item">
                <dt className="slices-detail-label slices-sub">Workspace</dt>
                <dd className="slices-detail-value" title={selected.workspace_id}>{selected.workspace_id}</dd>
              </div>
            ) : null}
            {selected.worker_kernel_ref ? (
              <div className="slices-detail-item">
                <dt className="slices-detail-label slices-sub">Worker machine</dt>
                <dd className="slices-detail-value" title={selected.worker_kernel_ref}>{selected.worker_kernel_ref}</dd>
              </div>
            ) : null}
            {selected.saved_state_status ? (
              <div className="slices-detail-item">
                <dt className="slices-detail-label slices-sub">Saved state</dt>
                <dd className="slices-detail-value">{selected.saved_state_status}</dd>
              </div>
            ) : null}
          </dl>

          {failure ? (
            <div className="slices-detail-error-row">
              <p className="slices-detail-error" data-slice-last-error>{failure.text}</p>
              {isSlicesNotSetUpFailure(selected.last_error) ? (
                <button
                  type="button"
                  className="slices-button"
                  data-slice-action="repair"
                  data-slice-target={selected.id}
                  disabled={selectedPending !== undefined || repairing}
                  onClick={() => { void repair(selected.id) }}
                >
                  {repairing ? "Repairing…" : "Repair"}
                </button>
              ) : null}
            </div>
          ) : null}
          {repairError && isSlicesNotSetUpFailure(selected.last_error) ? (
            <p className="slices-detail-error" role="alert" data-slice-repair-error>{repairError}</p>
          ) : null}

          {selected.provider_auth && selected.provider_auth.length > 0 ? (
            <div className="slices-auth-list" data-slice-provider-auth>
              {selected.provider_auth.map(auth => (
                <span key={`${auth.provider}:${auth.account_id ?? auth.email ?? auth.source}`} className="slices-auth-pill slices-sub">
                  {auth.provider}: {auth.state}{auth.email ? ` (${auth.email})` : ""}
                </span>
              ))}
            </div>
          ) : null}

          <pre className="slices-logs slices-sub" data-slice-logs>
            {failure?.raw ? `[last error] ${failure.raw}\n` : null}
            {inspection?.sliceId === selected.id && inspection.loading
              ? showLogsLoading ? "Loading logs…" : "\u00a0"
              : inspection?.sliceId === selected.id && inspection.logs.length > 0
                ? inspection.logs.map(entry => `[${entry.source}] ${entry.text}`).join("\n")
                : inspection?.sliceId === selected.id && inspection.logsError
                  ? inspection.logsError
                  : "No recent logs."}
          </pre>
        </section>
      ) : null}
    </div>
  )
}
