// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The colour picker inside the shell's field popover: a saturation and brightness field,
// a hue strip, the value as a field (Enter takes a colour of any form the token takes) and the theme's ten colours. A drag shows the colour
// on the field and is written when the pointer is let go; a swatch and Enter write at once.
import { memo, useRef, useState, type ComponentType, type KeyboardEvent, type PointerEvent } from "react"
import { createPortal } from "react-dom"
import { OpenArea } from "../../design-system/OpenArea.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { lookKit, type ThemeDocument } from "@chariox/terminal-os-model"
import { tokenValueFits } from "@chariox/terminal-os-model/dist/tokens/token-value.js"

import { ActionControl } from "../action-control.js"
import { useChoiceMenu } from "../use-choice-menu.js"
import { notificationMenuStyles } from "../notification-menu-styles.js"
import { installNotificationMenuStyles } from "../shell-sheets.js"

installNotificationMenuStyles(notificationMenuStyles)

type Hsv = { readonly h: number; readonly s: number; readonly v: number }

const hex2 = (part: number) => Math.round(part * 255).toString(16).padStart(2, "0")

export function hsvToHex({ h, s, v }: Hsv): string {
  const at = (n: number) => { const k = (n + h / 60) % 6; return v - v * s * Math.max(0, Math.min(k, 4 - k, 1)) }
  return `#${hex2(at(5))}${hex2(at(3))}${hex2(at(1))}`
}

/** A `#rgb` or `#rrggbb` colour as hue, saturation and brightness; null for any other form (a mix, a function). */
export function hexToHsv(value: string): Hsv | null {
  const match = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(value.trim())
  if (!match) return null
  const digits = match[1]!.length === 3 ? [...match[1]!].map(digit => digit + digit).join("") : match[1]!
  const [r, g, b] = [0, 2, 4].map(at => parseInt(digits.slice(at, at + 2), 16) / 255) as [number, number, number]
  const max = Math.max(r, g, b), range = max - Math.min(r, g, b)
  const h = range === 0 ? 0 : max === r ? 60 * (((g - b) / range + 6) % 6) : max === g ? 60 * ((b - r) / range + 2) : 60 * ((r - g) / range + 4)
  return { h, s: max === 0 ? 0 : range / max, v: max }
}

/** The theme's ten colours offered under the field. */
const swatches = ["status-idle", "status-unread", "pane-ansi-magenta", "danger", "status-waiting", "pane-ansi-cyan", "pane-ansi-yellow", "ink", "muted", "pink"]
const colourToken = lookKit.tokenByName("accent")!

const fraction = (event: PointerEvent<HTMLElement>) => {
  const rect = event.currentTarget.getBoundingClientRect()
  const clamp = (value: number) => Math.max(0, Math.min(1, value))
  return { x: clamp(rect.width ? (event.clientX - rect.left) / rect.width : 0), y: clamp(rect.height ? (event.clientY - rect.top) / rect.height : 0) }
}

export const ColourPicker = memo(function ColourPicker({ anchor, theme, value, phone = false, PhoneBack, onPick, onClose }: { readonly anchor: HTMLElement; readonly theme: ThemeDocument; readonly value: string; readonly phone?: boolean; readonly PhoneBack?: ComponentType<{ readonly onBack: () => void }> | undefined; readonly onPick: (value: string) => void; readonly onClose: () => void }) {
  const panel = useRef<HTMLDivElement>(null)
  const [hsv, setHsv] = useState<Hsv>(() => hexToHsv(value) ?? { h: 0, s: 0, v: 1 })
  const [draft, setDraft] = useState(value)
  const [wrong, setWrong] = useState(false)
  const dragging = useRef(false)
  useChoiceMenu(anchor, panel, onClose, null, "auto", false, true)
  const show = (next: Hsv) => { setHsv(next); setDraft(hsvToHex(next)); setWrong(false) }
  const take = (next: string) => { setDraft(next); setWrong(false); const parsed = hexToHsv(next); if (parsed) setHsv(parsed); onPick(next) }
  const drag = (move: (event: PointerEvent<HTMLElement>) => Hsv) => ({
    onPointerDown: (event: PointerEvent<HTMLElement>) => { dragging.current = true; event.currentTarget.setPointerCapture?.(event.pointerId); show(move(event)) },
    onPointerMove: (event: PointerEvent<HTMLElement>) => { if (dragging.current) show(move(event)) },
    onPointerUp: (event: PointerEvent<HTMLElement>) => { if (!dragging.current) return; dragging.current = false; const next = move(event); show(next); onPick(hsvToHex(next)) },
    onPointerCancel: () => { dragging.current = false },
  })
  const submitDraft = () => {
    const typed = draft.trim()
    if (tokenValueFits(colourToken, typed)) take(typed)
    else setWrong(true)
  }
  const keys = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key !== "Enter") return
    event.preventDefault()
    submitDraft()
  }
  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  return createPortal(<>
    {PhoneBack ? <PhoneBack onBack={onClose} /> : null}
    {phone ? <div className="appearance-phone-scrim" data-appearance-scrim onClick={event => { event.preventDefault(); event.stopPropagation(); onClose() }} /> : null}
    <div ref={panel} className="provider-menu agent-trigger-menu workflow-settings" role="dialog" aria-label="Colour" tabIndex={-1} data-colour-picker>
      <div className="customize-colour">
        <div className="customize-sv" data-colour-field style={{ backgroundColor: hsvToHex({ h: hsv.h, s: 1, v: 1 }) }} {...drag(event => { const at = fraction(event); return { h: hsv.h, s: at.x, v: 1 - at.y } })}>
          <span className="customize-knob" style={{ left: `${hsv.s * 100}%`, top: `${(1 - hsv.v) * 100}%` }} />
        </div>
        <div className="customize-hue" data-colour-hue {...drag(event => ({ ...hsv, h: Math.min(359.9, fraction(event).x * 360) }))}>
          <span className="customize-knob" style={{ left: `${(hsv.h / 360) * 100}%` }} />
        </div>
        {phone
          ? <div className="customize-colour-input"><input aria-label="Colour value" aria-invalid={wrong || undefined} value={draft} onChange={event => { setDraft(event.target.value); setWrong(false) }} onKeyDown={keys} /><ActionControl action="settings.theme"><OpenArea className="workflow-settings-button" data-action="save-colour" onClick={submitDraft}>Save</OpenArea></ActionControl></div>
          : <input aria-label="Colour value" aria-invalid={wrong || undefined} value={draft} onChange={event => { setDraft(event.target.value); setWrong(false) }} onKeyDown={keys} />}
        <div className="customize-swatches">
          {swatches.map(name => { const colour = lookKit.resolvedTokenValue(theme, name); return <ActionControl key={name} action="settings.theme"><ToolbarButton className="customize-swatch" data-swatch={name} label={colour} data-tooltip={colour} style={{ background: colour }} onClick={() => take(colour)} /></ActionControl> })}
        </div>
      </div>
    </div>
  </>, host)
})
