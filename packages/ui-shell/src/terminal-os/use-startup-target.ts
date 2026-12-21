// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A startup address is cleaned before acting on its intent so reload never repeats it.
import { useEffect, useRef, useState } from "react"
import { plainFailureText, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import { startupTarget, type InviteHost, type StartupTarget } from "./startup-target.js"
import type { RoomLaunch } from "./prepared-rooms.js"

type Outline = readonly OutlineKernel[]
type Pending = { readonly kernel: string; readonly sessionId: string; readonly title: string | null; readonly agentId?: string; readonly workflowId?: string; readonly join?: { readonly userId: string; readonly localToken: string } }

export interface StartupDeps {
  readonly href: string
  readonly ready: boolean
  readonly navigator: Navigator
  readonly outline: Outline
  /** The kernel list is still being read. */
  readonly directoryLoading: boolean
  readonly invites: InviteHost | undefined
  readonly openRoom: (room: RoomLaunch) => Promise<void>
  readonly openWorkflow: (workflow: { readonly kernelId: KernelId; readonly sessionId: string; readonly workflowId: string; readonly title: string }) => void
  readonly announce: (message: string) => void
  readonly openSettings: () => void
  readonly leaveAddress: () => void
}

const roomUnavailable = "This Room could not be opened."

export function useStartupTarget({ href, ready, navigator, outline, directoryLoading, invites, openRoom, openWorkflow, announce, openSettings, leaveAddress }: StartupDeps) {
  const [target] = useState<StartupTarget | null>(() => startupTarget(href))
  const [invite] = useState(() => target ? null : invites?.read(href) ?? null)
  const [inviteUnavailable, setInviteUnavailable] = useState(false)
  const consumed = useRef(false)
  const [pending, setPending] = useState<Pending | null>(null)
  const startupCallbacks = useRef({ leaveAddress, openSettings, announce, navigator })
  startupCallbacks.current = { leaveAddress, openSettings, announce, navigator }
  useEffect(() => {
    if ((!target && !invite) || !ready || consumed.current) return
    consumed.current = true
    const { leaveAddress: cleanAddress, openSettings: showSettings, announce: notify, navigator: nav } = startupCallbacks.current
    cleanAddress()
    if (target?.kind === "settings") { showSettings(); return }
    if (target?.kind === "workflow") { setPending({ kernel: target.kernel ?? "", sessionId: target.session, title: null, workflowId: target.workflow }); return }
    if (target?.kind === "room") { setPending({ kernel: target.kernel ?? "", sessionId: target.session, title: null, ...(target.agent ? { agentId: target.agent } : {}) }); return }
    if (invite?.kind === "unavailable") { setInviteUnavailable(true); return }
    if (invite?.kind !== "accept") return
    void (async () => {
      try {
        const accepted = await invite.accept()
        if (accepted.kind === "notice") { notify(accepted.message); return }
        // The joined kernel is added to the directory by the acceptance; the Room is looked for once that read is done.
        await nav.refreshDirectory()
        setPending({ kernel: accepted.kernelId, sessionId: accepted.sessionId, title: null, join: { userId: accepted.userId, localToken: accepted.localInviteToken } })
      } catch (error) { reportUiError("invite.accept", error); notify(plainFailureText(error, "This invite could not be accepted. Try again.")) }
    })()
  }, [target, invite, ready])
  const opening = useRef(false)
  useEffect(() => {
    if (!pending || opening.current) return
    const kernel = kernelOf(pending.kernel, pending.sessionId, outline)
    if (!kernel) {
      // The kernel list or the Room lists are still being read; a list that is complete without the Room ends the wait.
      const listing = directoryLoading || outline.some(item => item.roomList.state === "loading")
      if (!listing) { setPending(null); announce(roomUnavailable) }
      return
    }
    if (kernel.connectivity.state !== "connected") return
    opening.current = true
    const launch = async () => {
      try {
        let title = pending.title
        if (pending.join) {
          const joined = await navigator.requestKernel(kernel.id, { JoinSessionInvite: { invite_token: pending.join.localToken, user_id: pending.join.userId } })
          const session = (joined.SessionInviteJoined as { session?: { id?: unknown; alias?: unknown } } | undefined)?.session
          if (session?.id !== pending.sessionId) throw new Error("The machine did not join this invite.")
          if (typeof session.alias === "string") title = session.alias
        }
        const known = kernel.projects.flatMap(project => project.rooms).find(entry => entry.room.id === pending.sessionId)
        if (pending.workflowId) { openWorkflow({ kernelId: kernel.id, sessionId: pending.sessionId, workflowId: pending.workflowId, title: "Workflow" }); return }
        await openRoom({ kernelId: kernel.id, sessionId: pending.sessionId, title: known?.room.title ?? title ?? "Room", ...(pending.agentId ? { agentId: pending.agentId } : {}) })
      } catch (error) {
        reportUiError("startup.room", error)
        announce(roomUnavailable)
      } finally { setPending(null) }
    }
    void launch()
  }, [pending, outline, directoryLoading, navigator, openRoom, openWorkflow, announce])
  return { inviteUnavailable, dismissInvite: () => setInviteUnavailable(false) }
}

/** A link names its kernel by id or by the name it shows under; one without a kernel finds the Room in the lists. */
function kernelOf(ref: string, sessionId: string, outline: Outline): OutlineKernel | undefined {
  if (ref) return outline.find(item => item.id === ref) ?? outline.find(item => item.name === ref)
  return outline.find(item => item.projects.some(project => project.rooms.some(entry => entry.room.id === sessionId)))
}
