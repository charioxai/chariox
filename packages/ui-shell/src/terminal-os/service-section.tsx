// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../design-system/NavRowButton.js"
import { memo, useState, type ReactNode } from "react"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import { useCompact } from "./use-compact.js"

/** A phone detail keeps its mounted fields when the person goes back to the list. */
export const ServiceSection = memo(function ServiceSection({label, children, initiallyOpen = false}: {label: string; children: ReactNode; initiallyOpen?: boolean}) {
  const phone = useCompact()
  const [visit, setVisit] = useState<"new" | "open" | "closed">(initiallyOpen ? "open" : "new")
  if (!phone) return <>{children}</>
  return <>
    <ActionControl action="pane.disclosure"><NavRowButton className="phone-service-row" aria-haspopup="dialog" aria-expanded={visit === "open"} onClick={event => {
      event.currentTarget.focus({preventScroll: true})
      setVisit("open")
    }}><span>{label}</span><Icon name="chevron" /></NavRowButton></ActionControl>
    {visit !== "new" && <Overlay className="phone-service-section workflow-settings" label={label} open={visit === "open"} deferFocus="after-transition" onClose={() => setVisit("closed")}>{children}</Overlay>}
  </>
})
