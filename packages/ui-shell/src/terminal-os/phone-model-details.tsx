// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What follows the model's name on the phone's model button: beside it where the row has room, else on a second line.
import { useLayoutEffect, useRef } from "react"
import { Icon } from "./icon.js"
import { phoneTypeScale } from "./phone-type-styles.js"

const MIN_PHONE_NAME_PX = Number.parseFloat(phoneTypeScale.caption)

/** Keeps the phone model name at main text size when it fits, shrinks only down to the phone caption size (12px), and wraps at spaces into 2 lines inside the 44px trigger when still wider than its slot. */
export function PhoneModelName({ name }: { readonly name: string }) {
  const ref = useRef<HTMLSpanElement>(null)
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    let cancelled = false
    const fit = () => {
      if (cancelled) return
      el.removeAttribute("data-fit-scale")
      el.removeAttribute("data-wrap")
      el.style.removeProperty("--phone-model-name-scale")
      const avail = el.clientWidth
      const needed = el.scrollWidth
      if (avail <= 0 || needed <= avail + 0.5) return
      const view = el.ownerDocument.defaultView
      const basePx = Number.parseFloat(view?.getComputedStyle(el).fontSize ?? "") || Number.parseFloat(phoneTypeScale.text)
      const minScale = Math.min(1, MIN_PHONE_NAME_PX / basePx)
      const scale = Math.floor((avail / needed) * 1000) / 1000
      if (scale >= minScale) {
        el.setAttribute("data-fit-scale", "true")
        el.style.setProperty("--phone-model-name-scale", String(Math.min(0.99, scale)))
        // One refinement pass for non-linear glyph hinting/kerning so scrollWidth never exceeds clientWidth.
        const after = el.scrollWidth
        const afterAvail = el.clientWidth
        if (afterAvail <= 0 || after <= afterAvail + 0.5) return
        const refined = Math.floor((scale * (afterAvail / after) - 0.01) * 1000) / 1000
        if (refined >= minScale) {
          el.style.setProperty("--phone-model-name-scale", String(refined))
          return
        }
      }
      el.setAttribute("data-fit-scale", "true")
      el.style.setProperty("--phone-model-name-scale", String(minScale))
      if (/[ -]/.test(name)) {
        el.setAttribute("data-wrap", "true")
        // If even after breaking at spaces/hyphens a single token still overflows horizontally, fall back to single-line ellipsis (never half a letter).
        if (el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1) {
          el.removeAttribute("data-wrap")
        }
      }
    }
    fit()
    const view = el.ownerDocument.defaultView
    view?.document?.fonts?.ready?.then(fit, () => {})
    if (typeof view?.ResizeObserver !== "function") return () => { cancelled = true }
    const target = el.closest<HTMLElement>(".prompt-controls-settings") ?? el.parentElement ?? el
    const observer = new view.ResizeObserver(fit)
    observer.observe(target)
    return () => {
      cancelled = true
      observer.disconnect()
    }
  }, [name])
  return <span ref={ref} className="phone-model-trigger-name">{name}</span>
}

/** Typing hides the access alone (row 1070); the variant and the fast mode always show. */
export function PhoneModelDetails({ modeLabel, access, variant, fast }: { readonly modeLabel: string | null; readonly access: string | null; readonly variant: string | null; readonly fast: boolean }) {
  if (!modeLabel && !access && !variant && !fast) return null
  return <span className="phone-model-details">
    {modeLabel ? <small className="prompt-model-mode" data-execution-mode-badge>{modeLabel}</small> : null}
    {access || variant ? <span className="phone-model-effort">
      {access ? <small className="phone-model-summary">{variant ? `${access} / ` : access}</small> : null}
      {variant ? <small className="phone-model-variant">{variant}</small> : null}
    </span> : null}
    {fast ? <Icon name="bolt" className="prompt-speed-bolt" /> : null}
  </span>
}
