// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useState } from "react"
import { cancelPhoneField } from "./phone-sheet.js"
import { Overlay } from "./overlay.js"
import type { SkillPicker } from "./skill-picker.js"

export default function PhoneSkillPicker({ picker, close }: { picker: SkillPicker; close: () => void }) {
  const [query, setQuery] = useState(picker.query)
  const rows = picker.matches(query)
  return <Overlay label="Skills" className="app-popup work-editor-popup short-sheet" layer="app-popup-layer" onClose={close}>
    <div className="app-popup-body" data-skill-picker>
      <input type="search" data-autofocus onKeyDown={event => { cancelPhoneField(event, () => setQuery(picker.query)) }} aria-label="Search skills" value={query} onChange={event => setQuery(event.target.value)} />
      {rows.map(row => <button key={row.id} type="button" className="nav-row nav-row-primary" data-skill-row={row.id} onClick={() => picker.choose(row)}>
        <span>{row.label}</span><small>{row.description}</small>
      </button>)}
      {!rows.length && (picker.runtime === "missing" ? "This machine has no Skills service." : picker.loaded ? "No skill matches." : null)}
    </div>
  </Overlay>
}
