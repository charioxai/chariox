// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Headerless owner folder-grant manager for an App window (FILES-FOLDER-01).
// Strictly reads via `useAppFolderGrants` (`useResource` + `useAction`), closes on Esc / outside click,
// renders kernel-owned folder-request `RoomInteraction` cards verbatim through `<InteractionCards>` (never fabricating card text),
// and provides direct owner controls (`GrantAppFolder`, `DeclineAppFolderRequest`, `RevokeAppFolderGrant`).
import { memo, useEffect, useMemo, useRef, useState } from "react"
import type { AppFolderAccessMode, KernelId, Navigator, RoomInteraction } from "@chariox/terminal-domain"

import { useAppFolderGrants } from "../data/use-app-folder-grants.js"
import { InteractionCards } from "../interaction-cards.js"
import type { InteractionActions } from "../interaction-stripes.js"

export const AppFolderGrantsPanel = memo(function AppFolderGrantsPanel({
  navigator,
  kernelId,
  installationId,
  roomId,
  folderInteractions,
  onClose,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly installationId: string
  readonly roomId?: string | null
  /** Kernel-owned folder-request interactions from the session/user-domain feed (rendered verbatim via `<InteractionCards>`). */
  readonly folderInteractions?: readonly RoomInteraction[]
  readonly onClose: () => void
}) {
  const panelRef = useRef<HTMLDivElement>(null)
  const {
    state,
    busy,
    error,
    lastMutationError,
    refresh,
    approveFolderGrant,
    declineFolderRequest,
    revokeFolderGrant,
  } = useAppFolderGrants(navigator, kernelId, installationId)

  const [newPath, setNewPath] = useState("")
  const [newMode, setNewMode] = useState<AppFolderAccessMode>("read_only")
  const [requestModes, setRequestModes] = useState<Readonly<Record<string, AppFolderAccessMode>>>({})
  const [requestPaths, setRequestPaths] = useState<Readonly<Record<string, string>>>({})

  const refreshRef = useRef(refresh)
  refreshRef.current = refresh

  useEffect(() => {
    void refreshRef.current()
  }, [kernelId, installationId])

  // Headerless popup rule (UI rule 2): Esc and outside click close the panel; Esc inside a text field clears only focus.
  useEffect(() => {
    const doc = panelRef.current?.ownerDocument ?? document
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      const active = doc.activeElement
      if (active instanceof HTMLElement && active.tagName === "INPUT" && panelRef.current?.contains(active)) {
        event.stopPropagation()
        active.blur()
        return
      }
      event.stopPropagation()
      onClose()
    }
    const onPointerDown = (event: PointerEvent | MouseEvent) => {
      const target = event.target as Node | null
      if (target && panelRef.current && !panelRef.current.contains(target)) onClose()
    }
    doc.addEventListener("keydown", onKeyDown, true)
    doc.addEventListener("mousedown", onPointerDown, { capture: true, passive: true })
    return () => {
      doc.removeEventListener("keydown", onKeyDown, true)
      doc.removeEventListener("mousedown", onPointerDown, true)
    }
  }, [onClose])

  const kernelFolderCards = useMemo<readonly RoomInteraction[]>(
    () => (folderInteractions ?? []).filter(interaction =>
      interaction.folderPick !== undefined
      && (!interaction.folderPick.installationId || interaction.folderPick.installationId === installationId),
    ),
    [folderInteractions, installationId],
  )

  const cardOperationIds = useMemo(
    () => new Set(kernelFolderCards.map(card => card.folderPick?.operationId ?? card.id)),
    [kernelFolderCards],
  )

  const unmanagedPendingRequests = useMemo(
    () => state.pendingRequests.filter(req => !cardOperationIds.has(req.operationId)),
    [state.pendingRequests, cardOperationIds],
  )

  const requestModesRef = useRef(requestModes)
  requestModesRef.current = requestModes
  const pendingRequestsRef = useRef(state.pendingRequests)
  pendingRequestsRef.current = state.pendingRequests

  const folderCardActions = useMemo<InteractionActions>(() => ({
    passkey: () => false,
    sudo: async () => {},
    answer: async (interaction, choiceId, reply) => {
      const operationId = interaction.folderPick?.operationId ?? interaction.id
      if (choiceId === "decline") {
        const ok = await declineFolderRequest(operationId)
        if (!ok) throw lastMutationError() ?? new Error("Could not decline folder request.")
        return
      }
      const req = pendingRequestsRef.current.find(entry => entry.operationId === operationId)
      const accessMode = requestModesRef.current[operationId] ?? interaction.folderPick?.requestedMode ?? req?.requestedMode ?? "read_only"
      const ok = await approveFolderGrant({
        operationId,
        kernelPath: reply ?? "",
        accessMode,
      })
      if (!ok) throw lastMutationError() ?? new Error("Could not approve folder access.")
    },
  }), [approveFolderGrant, declineFolderRequest, lastMutationError])

  return (
    <div
      ref={panelRef}
      className="app-dev-mode-panel app-folder-grants-panel"
      role="dialog"
      aria-label="Approved folders"
      data-app-folder-grants-panel
    >
      {error ? (
        <div className="app-dev-mode-errors" role="alert" data-folder-grants-error>
          <small>{error}</small>
        </div>
      ) : null}

      {kernelFolderCards.length > 0 || unmanagedPendingRequests.length > 0 ? (
        <div className="app-folder-grants-section" data-folder-pending-list>
          <small>Pending folder requests</small>
          {kernelFolderCards.length > 0 ? (
            <InteractionCards
              roomId={roomId ?? installationId}
              interactions={kernelFolderCards}
              actions={folderCardActions}
              menu={interaction => {
                const operationId = interaction.folderPick?.operationId ?? interaction.id
                const req = state.pendingRequests.find(entry => entry.operationId === operationId)
                const modeValue = requestModes[operationId] ?? interaction.folderPick?.requestedMode ?? req?.requestedMode ?? "read_only"
                return (
                  <>
                    <button
                      type="button"
                      className={`app-view-footer-btn${modeValue === "read_only" ? " pressed" : ""}`}
                      data-folder-pending-mode="read_only"
                      data-folder-pending={operationId}
                      aria-pressed={modeValue === "read_only"}
                      onClick={() => setRequestModes(current => ({ ...current, [operationId]: "read_only" }))}
                    >
                      <span>Read-only</span>
                    </button>
                    <button
                      type="button"
                      className={`app-view-footer-btn${modeValue === "read_write" ? " pressed" : ""}`}
                      data-folder-pending-mode="read_write"
                      aria-pressed={modeValue === "read_write"}
                      onClick={() => setRequestModes(current => ({ ...current, [operationId]: "read_write" }))}
                    >
                      <span>Read &amp; write</span>
                    </button>
                  </>
                )
              }}
            />
          ) : null}
          {unmanagedPendingRequests.map(request => {
            const modeValue = requestModes[request.operationId] ?? request.requestedMode
            const pathValue = requestPaths[request.operationId] ?? ""
            return (
              <form
                key={request.operationId}
                className="app-folder-grant-row"
                data-folder-pending={request.operationId}
                onSubmit={event => {
                  event.preventDefault()
                  void approveFolderGrant({
                    operationId: request.operationId,
                    kernelPath: pathValue,
                    accessMode: modeValue,
                  }).then(ok => {
                    if (ok) {
                      setRequestPaths(current => {
                        const next = { ...current }
                        delete next[request.operationId]
                        return next
                      })
                    }
                  })
                }}
              >
                <div className="app-folder-grant-meta">
                  <span>{request.reason}</span>
                  <input
                    type="text"
                    className="app-dev-mode-input"
                    value={pathValue}
                    placeholder="~/Notes or /path/on/machine"
                    aria-label="Folder path on machine"
                    data-folder-pending-path={request.operationId}
                    onChange={event => {
                      const nextPath = event.currentTarget.value
                      setRequestPaths(current => ({ ...current, [request.operationId]: nextPath }))
                    }}
                  />
                </div>
                <div className="app-dev-mode-row">
                  <button
                    type="button"
                    className={`app-view-footer-btn${modeValue === "read_only" ? " pressed" : ""}`}
                    data-folder-pending-mode="read_only"
                    aria-pressed={modeValue === "read_only"}
                    onClick={() => setRequestModes(current => ({ ...current, [request.operationId]: "read_only" }))}
                  >
                    <span>Read-only</span>
                  </button>
                  <button
                    type="button"
                    className={`app-view-footer-btn${modeValue === "read_write" ? " pressed" : ""}`}
                    data-folder-pending-mode="read_write"
                    aria-pressed={modeValue === "read_write"}
                    onClick={() => setRequestModes(current => ({ ...current, [request.operationId]: "read_write" }))}
                  >
                    <span>Read &amp; write</span>
                  </button>
                  <button
                    type="submit"
                    className="app-view-footer-btn variant-primary"
                    data-folder-action="approve-pending"
                    disabled={busy || pathValue.trim().length === 0}
                  >
                    <span>Approve</span>
                  </button>
                  <button
                    type="button"
                    className="app-view-footer-btn"
                    data-folder-action="decline-pending"
                    disabled={busy}
                    onClick={() => void declineFolderRequest(request.operationId)}
                  >
                    <span>Decline</span>
                  </button>
                </div>
              </form>
            )
          })}
        </div>
      ) : null}

      <form
        className="app-folder-grants-section"
        data-folder-grant-form
        onSubmit={event => {
          event.preventDefault()
          void approveFolderGrant({ kernelPath: newPath, accessMode: newMode }).then(ok => {
            if (ok) setNewPath("")
          })
        }}
      >
        <small>Approve a folder on this machine</small>
        <input
          type="text"
          className="app-dev-mode-input"
          value={newPath}
          placeholder="~/Notes or /path/on/machine"
          aria-label="Folder path on machine"
          data-folder-grant-path
          onChange={event => setNewPath(event.currentTarget.value)}
        />
        <div className="app-dev-mode-row">
          <button
            type="button"
            className={`app-view-footer-btn${newMode === "read_only" ? " pressed" : ""}`}
            data-folder-mode="read_only"
            aria-pressed={newMode === "read_only"}
            onClick={() => setNewMode("read_only")}
          >
            <span>Read-only</span>
          </button>
          <button
            type="button"
            className={`app-view-footer-btn${newMode === "read_write" ? " pressed" : ""}`}
            data-folder-mode="read_write"
            aria-pressed={newMode === "read_write"}
            onClick={() => setNewMode("read_write")}
          >
            <span>Read &amp; write</span>
          </button>
          <button
            type="submit"
            className="app-view-footer-btn variant-primary"
            data-folder-action="grant"
            disabled={busy || newPath.trim().length === 0}
          >
            <span>Approve folder</span>
          </button>
        </div>
      </form>

      <div className="app-folder-grants-section" data-folder-active-list>
        {(() => {
          const activeGrants = state.grants.filter(grant => grant.status !== "revoked")
          return <>
            <small>Active folder grants ({activeGrants.length})</small>
            {activeGrants.length === 0 ? (
              <small data-folder-grants-empty>No approved folders.</small>
            ) : (
              activeGrants.map(grant => (
                <div key={grant.grantId} className="app-folder-grant-row" data-folder-grant={grant.grantId}>
                  <div className="app-folder-grant-meta">
                    <span>{grant.displayPath}</span>
                    <small>
                      {grant.accessMode === "read_write" ? "Read & write" : "Read-only"}
                      {!grant.pinnedIdentityValid ? " · Moved or unavailable" : ""}
                    </small>
                  </div>
                  <button
                    type="button"
                    className="app-view-footer-btn variant-danger"
                    data-folder-action="revoke"
                    data-revoke-grant-id={grant.grantId}
                    disabled={busy || grant.status === "revoking"}
                    onClick={() => void revokeFolderGrant(grant.grantId)}
                  >
                    <span>{grant.status === "revoking" ? "Revoking…" : "Revoke"}</span>
                  </button>
                </div>
              ))
            )}
          </>
        })()}
      </div>
    </div>
  )
})
