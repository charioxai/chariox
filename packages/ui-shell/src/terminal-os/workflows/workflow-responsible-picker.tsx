// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { SearchInput } from "../../design-system/SearchInput.js"
import { PhoneSheet } from "../phone-sheet.js"
import { Fragment, memo, useMemo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { type KernelId, type Navigator, type ResponsiblePaging, type ResponsibleTarget } from "@chariox/terminal-domain"
import { noResponsiblePaging, olderRoomsStep, responsibleChoices, roomAge, roomKey, sameResponsible } from "@chariox/terminal-domain/workflows"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { useKernelRoster } from "../kernel-status.js"
import { useStore } from "../use-store.js"
import { useChoiceMenu } from "../use-choice-menu.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"

/** What the picker hands back: the target the kernel is asked for, and the name the row shows while it asks. */
export interface ResponsiblePick { readonly target: ResponsibleTarget; readonly name: string }

/** The person, or one agent of a machine, Project and Room the person owns; the list is the Sidebar's own data. */
export const WorkflowResponsiblePicker = memo(function WorkflowResponsiblePicker({ anchor, navigator, home, current, pick, close }: { readonly anchor: HTMLElement; readonly navigator: Navigator; readonly home: KernelId; readonly current: ResponsibleTarget; readonly pick: (pick: ResponsiblePick) => void; readonly close: () => void }) {
  const compact = useCompact()
  const panel = useRef<HTMLDivElement>(null)
  const kernels = useKernelRoster(navigator.kernels), rooms = useStore(navigator.rooms)
  const [search, setSearch] = useState(""), [paging, setPaging] = useState<ResponsiblePaging>(noResponsiblePaging)
  const choices = useMemo(() => responsibleChoices(rooms, kernels, home, search, paging), [rooms, kernels, home, search, paging])
  useChoiceMenu(anchor, panel, close, [choices], "auto", false)
  useFastTouchTap(panel, compact, 'button[role="menuitem"]:not(:disabled), button[role="menuitemradio"]:not(:disabled)', ".workflow-responsible-menu")
  const now = Date.now()
  const choose = (next: ResponsiblePick) => { close(); if (!sameResponsible(next.target, current)) pick(next) }
  const flip = (key: string) => setPaging(value => ({ ...value, flipped: value.flipped.includes(key) ? value.flipped.filter(entry => entry !== key) : [...value.flipped, key] }))
  const showOlder = (key: string) => setPaging(value => ({ ...value, extra: { ...value.extra, [key]: (value.extra[key] ?? 0) + olderRoomsStep } }))
  const rows = () => [...(panel.current?.querySelectorAll<HTMLElement>("button:not(:disabled)") ?? [])]
  return createPortal(<div ref={panel} className="provider-menu notification-source-menu workflow-responsible-menu" role="menu" aria-label="Responsible" tabIndex={-1}>
    <PhoneSheet back={close} opener={anchor} deferFocus={compact} />
    <SearchInput className="notification-source-search" aria-label="Search agents" placeholder="Search" value={search} autoFocus={!compact} onChange={event => setSearch(event.target.value)}
      onKeyDown={event => {
        if (event.key === "ArrowDown") { event.preventDefault(); rows()[0]?.focus() }
        // Enter takes the first agent the search leaves; with nothing typed it takes the person.
        if (event.key === "Enter") { event.preventDefault(); (panel.current?.querySelector<HTMLElement>(search.trim() ? "[data-responsible-agent]" : "[data-responsible-person]"))?.click() }
      }} />
    {choices.you ? <ActionControl action="workflow.responsible"><NavRowButton role="menuitemradio" aria-checked={current.kind === "person"} className={`nav-row-primary${current.kind === "person" ? " active" : ""}`} data-responsible-person onClick={() => choose({ target: { kind: "person" }, name: "You" })}><span>You</span></NavRowButton></ActionControl> : null}
    {choices.machines.map(machine => <div key={machine.kernelId} className="responsible-machine-group">
      <div className="responsible-machine">{machine.name}{machine.thisMachine ? <small>this machine</small> : null}</div>
      {machine.projects.map(project => <div key={project.key}>
        <div className="responsible-project">{project.name}</div>
        {project.rooms.map(room => <Fragment key={room.id}>
          <ActionControl action="workflow.responsible"><NavRowButton role="menuitem" className="nav-row-compact responsible-room" aria-expanded={room.open} data-responsible-room={room.id} onClick={() => flip(roomKey(machine.kernelId, room.id))}><Icon name="chevron" className={room.open ? "expanded" : ""} /><span data-tooltip={room.title} data-tooltip-overflow>{room.title}</span><small>{roomAge(room.lastActiveMs, now)}</small></NavRowButton></ActionControl>
          {room.open ? room.agents.map(agent => {
            const target: ResponsibleTarget = { kind: "agent", kernel_id: machine.kernelId, room_id: room.id, agent_id: agent.id }
            const chosen = sameResponsible(target, current)
            return <ActionControl key={agent.id} action="workflow.responsible"><NavRowButton role="menuitemradio" aria-checked={chosen} className={`nav-row-compact responsible-agent${chosen ? " active" : ""}`} data-responsible-agent={agent.id} onClick={() => choose({ target, name: agent.name })}><span data-tooltip={agent.name} data-tooltip-overflow>{agent.name}</span></NavRowButton></ActionControl>
          }) : null}
        </Fragment>)}
        {project.older > 0 ? <ActionControl action="workflow.responsible"><NavRowButton role="menuitem" className="nav-row-compact responsible-more" data-responsible-older={project.key} onClick={() => showOlder(project.key)}><span>Show older</span><small>{project.older}</small></NavRowButton></ActionControl> : null}
      </div>)}
    </div>)}
  </div>, anchor.closest(".shell") ?? anchor.ownerDocument.body)
})
