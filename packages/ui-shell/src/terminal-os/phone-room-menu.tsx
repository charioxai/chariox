// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Fragment, memo, useLayoutEffect, useRef, useState } from "react"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ActionControl } from "./action-control.js"
import { PhoneLocalButton } from "./phone-local-button.js"
import PhoneSheetControls from "./phone-sheet-controls.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { Overlay } from "./overlay.js"
import type { PhoneChoice } from "./use-phone-navigation.js"

export type RoomMenuVisit = { agents: boolean; rootTop: number; top: number; row: string | null; opened: boolean }

export const PhoneRoomMenu = memo(function PhoneRoomMenu({ choices, close, closeTab, visit }: { closeTab: (id: string) => void; choices: readonly PhoneChoice[]; close: () => void; visit: RoomMenuVisit }) {
  const [agents, setAgents] = useState(visit.agents)
  const list = useRef<HTMLDivElement>(null)
  const anchor = useRef({ returning: false })
  useFastTouchTap(list, true, "button.nav-row", ".phone-room-menu-list, .phone-room-menu")
  const back = () => { if (agents) { visit.agents = false; visit.row = null; anchor.current.returning = true; setAgents(false) } else { visit.opened = false; close() } }
  // This menu already ships in the lazy phone bar. Mount its controls with the overlay
  // so the first frame uses sheet geometry, even on a cold page.
  usePhoneScreenBack(back)
  useLayoutEffect(() => {
    if (!list.current) return
    const previous = visit.row ? [...list.current.querySelectorAll<HTMLButtonElement>("[data-room-menu-row]")].find(button => button.dataset.roomMenuRow === visit.row) : undefined
    if (previous) {
      previous.focus({ preventScroll: true })
      list.current.scrollTop = visit.top
    } else if (agents) {
      list.current.scrollTop = 0
      list.current.querySelector<HTMLButtonElement>("[data-phone-room-agent]")?.focus({ preventScroll: true })
    } else if (anchor.current.returning) {
      list.current.querySelector<HTMLButtonElement>("[data-phone-room-agents]")?.focus({ preventScroll: true })
      list.current.scrollTop = visit.rootTop
    }
  }, [agents, visit])
  const open = (choice: PhoneChoice) => {
    visit.row = choice.id
    visit.top = list.current!.scrollTop
    visit.opened = !choice.tabId
    close()
    choice.open()
  }
  const agentsView = choices.find(choice => choice.attribute === "data-room-panel" && choice.value === "agents")
  return <Overlay Sheet={PhoneSheetControls} label="Room navigation" className="phone-room-menu short-sheet" deferFocus={!visit.row && !agents && !anchor.current.returning ? "after-transition" : false} onClose={back} onHome={() => { visit.opened = false; close() }}>
    <div className="phone-room-menu-list" ref={list} role="menu" aria-label={agents ? "Room agents" : "Room sections"}>
      {agents && agentsView && <ActionControl action="room.view_select"><NavRowButton role="menuitem" data-room-menu-row={agentsView.id} onClick={() => open(agentsView)}>Open agents view</NavRowButton></ActionControl>}
      {choices.filter(choice => agents === (choice.attribute === "data-room-agent" || choice.attribute === "data-room-action" && choice.value === "create-agent")).map(choice => {
        const push = choice === agentsView
        const props = {
          role: "menuitem" as const, "data-room-menu-row": choice.id,
          "aria-current": choice.selected || undefined, "data-phone-room-agents": push || undefined,
          "data-phone-room-agent": choice.attribute === "data-room-agent" ? choice.value : undefined,
          onClick: () => { if (push) { visit.rootTop = list.current!.scrollTop; visit.agents = true; visit.row = null; setAgents(true) } else open(choice) },
        }
        return <Fragment key={choice.id}>
          {!push && choice.tabId ? <ActionControl action="tab.select"><NavRowButton {...props}>{choice.label}</NavRowButton></ActionControl>
            : !push && choice.attribute === "data-room-agent" ? <ActionControl action="room.agent_select"><NavRowButton {...props}>{choice.label}</NavRowButton></ActionControl>
            : !push && choice.attribute === "data-room-action" && choice.value === "create-agent" ? <ActionControl action="room.agent_new"><NavRowButton {...props}>{choice.label}</NavRowButton></ActionControl>
            : !push && choice.attribute === "data-room-action" && choice.value === "open-view" ? <ActionControl action="room.view_open"><NavRowButton {...props}>{choice.label}</NavRowButton></ActionControl>
            : !push && choice.attribute === "data-room-panel" ? <ActionControl action="room.view_select"><NavRowButton {...props}>{choice.label}</NavRowButton></ActionControl>
            : !push && choice.attribute === "data-terminal-tab" ? <ActionControl action="room.terminal"><NavRowButton {...props}>{choice.label}</NavRowButton></ActionControl>
            : <PhoneLocalButton type="button" className="nav-row" data-phone-local="room-menu-item" {...props}>{choice.label}</PhoneLocalButton>}
          {choice.tabId && <ActionControl action="tab.close"><NavRowButton role="menuitem" aria-label={`Close ${choice.label} tab`}
            onClick={() => { close(); closeTab(choice.tabId!) }}>Close {choice.label} tab</NavRowButton></ActionControl>}
          {choice.remove && <ActionControl action="room.view_remove"><NavRowButton role="menuitem"
            onClick={() => { close(); choice.remove!.run() }}>{choice.remove.label}</NavRowButton></ActionControl>}
        </Fragment>
      })}
    </div>
  </Overlay>
})
