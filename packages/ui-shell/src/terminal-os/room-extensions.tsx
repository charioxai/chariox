// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room's Extensions view: pick one of the Room's agents and tick the MCPs, Scripts and
// Connectors it may use, in the prototype's Node-extensions panel. Skills are not here:
// they are used through `$` in the prompt.
import { Fragment, memo, useEffect, useMemo, useRef, useState, useLayoutEffect } from "react"
import { reportUiError } from "./ui-error.js"

import { deviceLockResource, heldViewLink, roomExtensionsResource, type KernelId, type Navigator } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { extensionGroups, extensionsChanged, startRoomExtensions, type RoomExtensionsSession } from "./room-extensions-session.js"
import { useStillLoading } from "./loading-patience.js"
import { useStore } from "./use-store.js"
import { useDataStore } from "./data/data-context.js"
import { useOptionalResource } from "./data/use-resource.js"

export const RoomExtensions = memo(function RoomExtensions({ navigator, kernelId, roomId, agentId, fixedAgent = false, onChanged }: { readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string; readonly agentId: string | null; readonly fixedAgent?: boolean; /** The kernel accepted a grant or revoke: the agents' audit has a new entry. */ readonly onChanged: () => void }) {
  const store = useDataStore()
  const [retired, setRetired] = useState(false)
  const [retireEpoch, setRetireEpoch] = useState(0)
  useEffect(() => {
    setRetired(false)
    const stopRetired = store.onRetired(() => {
      const signedOut = typeof store.principal === "function" ? store.principal() === null : true
      setRetired(signedOut)
      setRetireEpoch(n => n + 1)
    })
    const stopSettled = store.onSettledAfterRetirement(() => setRetired(false))
    return () => { stopRetired(); stopSettled() }
  }, [store])
  const lockView = useOptionalResource(deviceLockResource, kernelId, undefined)
  const deviceLocked = lockView.state === "data" && lockView.data.enforced_for_client && (lockView.data.locked || lockView.data.chariox_locked)

  const [session, setSession] = useState<RoomExtensionsSession | null>(null)
  // The agent the person had in the prompt when the view opened; choosing another is the view's own business.
  const opening = useRef(agentId)
  const fixedId = fixedAgent ? agentId : null
  const onChangedRef = useRef(onChanged)
  onChangedRef.current = onChanged
  // Before the first picture, so a remembered list is on it.
  useLayoutEffect(() => {
    if (retired) {
      setSession(null)
      return
    }
    const link = heldViewLink(navigator, kernelId)
    const started = startRoomExtensions(link, roomId, fixedAgent ? fixedId : opening.current, () => onChangedRef.current(), fixedAgent, {
      read: agent => { const view = store.view(roomExtensionsResource, kernelId, { roomId, agentId: agent }); return view.state === "data" ? view.data : null },
      readAny: () => {
        for (const holder of store.holders(roomExtensionsResource)) {
          if (holder.kernel !== kernelId) continue
          try {
            const parsed = JSON.parse(holder.params) as unknown
            if (Array.isArray(parsed) && parsed[0] === roomId && typeof parsed[1] === "string") {
              return { agentId: parsed[1], extensions: holder.data }
            }
          } catch { /* ignore malformed params */ }
        }
        return null
      },
      save: (agent, extensions) => store.put(roomExtensionsResource, kernelId, { roomId, agentId: agent }, extensions),
      forget: agent => store.forget(roomExtensionsResource, kernelId, { roomId, agentId: agent }),
    })
    setSession(started)
    return () => { started.close(); void link.close() }
  }, [navigator, store, kernelId, roomId, fixedAgent, fixedId, retired, retireEpoch])
  if (retired || deviceLocked) return null
  return session ? <Panel session={session} fixedAgent={fixedAgent} /> : null
})

const Panel = memo(function Panel({ session, fixedAgent }: { readonly session: RoomExtensionsSession; readonly fixedAgent: boolean }) {
  const state = useStore(session.state)
  const showLoading = useStillLoading(state.phase === "loading" && !state.listed, state.agentId ?? "room-extensions")
  useEffect(() => { if (state.phase === "failed") reportUiError("room-extensions", state.reason) }, [state.phase, state.reason])
  useEffect(() => { if (state.notice?.phase === "failed") reportUiError("room-extensions.apply", state.notice.message) }, [state.notice])
  const needle = state.search.trim().toLowerCase()
  const visible = (row: { readonly name: string; readonly detail: string }) => needle === "" || `${row.name} ${row.detail}`.toLowerCase().includes(needle)
  const rowsByKind = useMemo(() => {
    const grouped = new Map<string, (typeof state.rows)[number][]>()
    for (const row of state.rows) {
      let bucket = grouped.get(row.kind)
      if (!bucket) { bucket = []; grouped.set(row.kind, bucket) }
      bucket.push(row)
    }
    return grouped
  }, [state.rows])
  const draftSet = useMemo(() => new Set(state.draft), [state.draft])
  return (
    <div className="workflow-settings workflow-extensions-settings" data-room-extensions data-phase={state.phase}>
      {fixedAgent ? <dl className="workflow-node-parameters" aria-label="Extension agent details">{[["Alias", state.agents.find(agent => agent.id === state.agentId)?.label ?? ""], ["ID", state.agentId ?? ""]].map(([label, value]) => <Fragment key={label}><dt>{label}</dt><dd data-tooltip={value} data-tooltip-overflow="">{value}</dd></Fragment>)}</dl> : <div className="room-setup-list">
        <label className="room-setup-row"><Icon name="agent" /><span className="room-setup-label">Agent</span>
          <select className="ui-select" data-extension-agent value={state.agentId ?? ""} disabled={state.agents.length === 0 || state.applying} onChange={event => session.chooseAgent(event.target.value)}>
            {state.agents.length === 0 ? <option value="">No agents</option> : null}
            {state.agents.map(agent => <option key={agent.id} value={agent.id}>{agent.label}</option>)}
          </select></label>
      </div>}
      <label className="workflow-inspector-text"><span>Search extensions</span>
        <input data-extension-search value={state.search} placeholder="Name, description, adapter" onChange={event => session.search(event.target.value)} />
      </label>
      {state.stale ? <p className="settings-accounts-note" role="status" data-room-extensions-stale="true">Offline — showing last known extensions.</p> : null}
      {showLoading ? <div className="workflow-extensions-loading"><span className="agent-dot working" aria-hidden="true" />Loading extensions</div> : null}
      {state.phase === "failed" ? <p className="workflow-settings-notice error" role="alert" data-extension-error>{state.reason}</p> : null}
      {state.phase !== "failed" && state.listed ? (
        <div
          className="workflow-extensions-sections"
          onPointerDown={() => session.holdReorder(true)}
          onPointerUp={() => session.holdReorder(false)}
          onPointerCancel={() => session.holdReorder(false)}
        >
          {extensionGroups.map(group => {
            const rows = rowsByKind.get(group.kind) ?? []
            return (
              <section key={group.kind} className="workflow-extensions-section" data-extension-section={group.kind}>
                <header>{group.title}</header>
                {rows.map(row => (
                  <label key={row.key} className="workflow-inspector-check workflow-extension-toggle" data-extension-row hidden={!visible(row)}>
                    <input type="checkbox" data-extension-toggle={row.key} checked={draftSet.has(row.key)} disabled={state.applying} onChange={() => session.toggle(row.key)} />
                    <span className="workflow-extension-copy"><span data-extension-label>{row.name}</span>{row.detail ? <span data-extension-detail>{row.detail}</span> : null}</span>
                  </label>
                ))}
                {rows.length === 0 ? <p className="workflow-settings-muted" data-extension-empty>{group.empty}</p> : null}
              </section>
            )
          })}
        </div>
      ) : null}
      <div className="workflow-node-field-actions">
        {state.phase === "failed" ? <button type="button" className="workflow-settings-button" data-extension-retry onClick={() => { session.retry() }}>Try again</button> : null}
        <ActionControl action="room.extensions"><button type="button" className="button-inverted" data-extension-apply disabled={state.phase !== "ready" || state.stale || state.applying || !extensionsChanged(state)} onClick={() => { void session.apply() }}>{state.applying ? "Applying…" : "Apply"}</button></ActionControl>
      </div>
      {state.notice?.phase === "ready" ? <p className="workflow-settings-notice" role="status">{state.notice.message}</p> : null}
    </div>
  )
})
