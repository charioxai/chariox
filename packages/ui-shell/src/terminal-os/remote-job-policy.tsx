// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { MenuRow } from "../design-system/MenuRow.js"
import { memo, useEffect, useRef, useState } from "react"
import { offloadPolicyLabel, offloadPolicyShortLabel, type KernelId, type Navigator, type OffloadPolicy, type RemoteJobScope } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { useRemoteJobPolicy } from "./data/use-remote-jobs.js"
import { Icon } from "./icon.js"
import { OptionChooser } from "./lazy-surfaces.js"
import { useCompact } from "./use-compact.js"

/** The prototype choice row in Room settings and the agent's details/menu. */
export const RemoteJobPolicyOption = memo(function RemoteJobPolicyOption({ navigator, kernelId, scope, onOpen, otherOpen = false }: { readonly navigator: Navigator; readonly kernelId: KernelId; readonly scope: RemoteJobScope; readonly onOpen?: () => void; readonly otherOpen?: boolean }) {
  const compact = useCompact()
  const setting = useRemoteJobPolicy(navigator, kernelId, scope)
  // `focus`: opened by a click or Enter, which hands the keyboard to the choices; a hovering pointer leaves it where it is.
  const [open, setOpen] = useState<{ readonly anchor: HTMLElement; readonly focus: boolean } | null>(null)
  const leaving = useRef<ReturnType<typeof setTimeout> | null>(null)
  const stay = () => { if (leaving.current) clearTimeout(leaving.current); leaving.current = null }
  useEffect(() => stay, [])
  useEffect(() => { if (otherOpen) setOpen(null) }, [otherOpen])
  if (!setting.available || !setting.value) return null
  const value = setting.value
  const parent = scope.agentId ? "Room" : "project"
  const inherited = value.policy === null
  const choices = [
    { value: "inherit", label: `As ${parent} · ${offloadPolicyLabel(value.inherited_policy)}` },
    ...(["off", "when_busy", "always_heavy"] as const).map(value => ({ value, label: offloadPolicyLabel(value) })),
  ]
  const show = (element: HTMLElement, focus: boolean) => { stay(); onOpen?.(); setOpen(previous => previous?.anchor === element && (previous.focus || !focus) ? previous : { anchor: element, focus }) }
  // Leaving the row or its choices for anything but the other closes them after a beat, so crossing the gap keeps them.
  const leave = (to: EventTarget | null) => {
    if (to instanceof Node && open?.anchor.contains(to)) return
    stay()
    leaving.current = setTimeout(() => { leaving.current = null; setOpen(null) }, 120)
  }
  return <>
    <ActionControl action="room.remote_jobs"><MenuRow role="menuitem" data-remote-job-policy={scope.agentId ? "agent" : "session"} aria-label={`Remote jobs: ${inherited ? `As ${parent} · ` : ""}${offloadPolicyLabel(value.effective_policy)}`} aria-haspopup="menu" aria-expanded={open !== null}
      onPointerEnter={compact ? undefined : event => { if (event.pointerType !== "touch" && !event.currentTarget.closest("[data-phone-sheet]")) show(event.currentTarget, false) }} onPointerLeave={compact ? undefined : event => leave(event.relatedTarget)} onClick={event => show(event.currentTarget, true)}>
      <span>Remote jobs</span><strong>{inherited ? `As ${parent}` : offloadPolicyShortLabel(value.effective_policy)}</strong><Icon name="chevron" />
    </MenuRow></ActionControl>
    {open ? <OptionChooser anchor={open.anchor} takeFocus={open.focus} onPointerEnter={stay} onPointerLeave={leave} label="Remote jobs" choices={choices} selected={value.policy ?? "inherit"} onClose={() => setOpen(null)} onChoose={next => { setOpen(null); void setting.run(next === "inherit" ? null : next as OffloadPolicy) }} /> : null}
  </>
})
