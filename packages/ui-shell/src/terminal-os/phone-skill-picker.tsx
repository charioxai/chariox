// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { SearchInput } from "../design-system/SearchInput.js"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { memo, useRef, useState } from "react"
import { cancelPhoneField } from "./phone-sheet.js"
import { Overlay } from "./overlay.js"
import type { SkillPicker } from "./skill-picker.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

const PhoneSkillPicker = memo(function PhoneSkillPicker({ picker, close }: { picker: SkillPicker; close: () => void }) {
  const [query, setQuery] = useState(picker.query)
  const body = useRef<HTMLDivElement>(null)
  useFastTouchTap(body, true, ".nav-row", ".short-sheet, .app-popup-body")
  const rows = picker.matches(query)
  return <Overlay label="Skills" className="app-popup work-editor-popup short-sheet" layer="app-popup-layer" onClose={close} deferFocus>
    <div ref={body} className="app-popup-body" data-skill-picker>
      <SearchInput data-autofocus onKeyDown={event => { cancelPhoneField(event, () => setQuery(picker.query)) }} aria-label="Search skills" value={query} onChange={event => setQuery(event.target.value)} />
      {rows.map(row => <NavRowButton key={row.id} className="nav-row-primary" data-skill-row={row.id} onClick={() => picker.choose(row)}>
        <span>{row.label}</span><small>{row.description}</small>
      </NavRowButton>)}
      {!rows.length && (picker.runtime === "missing" ? "This machine has no Skills service." : picker.loaded ? "No skill matches." : null)}
    </div>
  </Overlay>
})

export default PhoneSkillPicker
