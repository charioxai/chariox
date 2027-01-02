// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The `$` picker's list (on a phone, its "Choose a skill" button and sheet): drawn once the person types `$`, so its code loads then (or with
// the idle prefetch) and not with the Prompt bar's first paint (skill-picker.tsx).
import { NavRowButton } from "../design-system/NavRowButton.js"
import { OpenArea } from "../design-system/OpenArea.js"
import { memo, useState } from "react"

import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { Overlay } from "./overlay.js"
import type { SkillPicker } from "./skill-picker.js"

const phoneSkills = deferredChunk("phone-skill-picker", () => import("./phone-skill-picker.js"))

/** The list under the `$`; the text field keeps focus, and the keys go through the picker's `key`. */
export const SkillPickerMenu = memo(function SkillPickerMenu({ picker, phone }: { readonly picker: SkillPicker; readonly phone: boolean }) {
  if (phone) return <PhoneSkillChoice picker={picker} />
  if (picker.runtime === "missing") return <div className="provider-menu skill-picker" data-skill-picker data-prompt-owned="true" role="status"><div className="skill-picker-empty">This machine has no Skills service.</div></div>
  if (picker.rows.length === 0) return picker.loaded ? <div className="provider-menu skill-picker" data-skill-picker data-prompt-owned="true" role="status"><div className="skill-picker-empty">No skill matches.</div></div> : null
  return <div className="provider-menu skill-picker" data-skill-picker data-prompt-owned="true" role="listbox" aria-label="Skills">
    {picker.rows.map((row, position) => <NavRowButton key={row.id} role="option" className="nav-row-primary" aria-selected={position === picker.index} data-skill-row={row.id}
      onMouseDown={event => { event.preventDefault(); picker.choose(row) }}><span>{row.label}</span><small>{row.description}</small></NavRowButton>)}
  </div>
})

function PhoneSkillChoice({ picker }: { picker: SkillPicker }) {
  const [browsing, setBrowsing] = useState(false)
  const close = () => setBrowsing(false)
  return <>
    <OpenArea className="skill-picker" data-action="choose-skill" aria-haspopup="dialog" aria-expanded={browsing}
      onClick={event => { event.currentTarget.focus(); setBrowsing(true) }}>Choose a skill</OpenArea>
    {browsing && <LoadedPhoneSkillPicker picker={picker} close={close} />}
  </>
}

function LoadedPhoneSkillPicker({ picker, close }: { picker: SkillPicker; close: () => void }) {
  const chunk = useDeferredChunk(phoneSkills)
  if (chunk === "loading") return null
  if (chunk === "failed") return <Overlay label="Skills" className="app-popup work-editor-popup" layer="app-popup-layer" onClose={close}>
    <ChunkLoadFailed message="Skills did not load." />
  </Overlay>
  return <chunk.default picker={picker} close={close} />
}
