// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"

export type SteadyLabelProps = {
  /** The label shown right now. */
  readonly label: string
  /** Every label this control can switch between in place (e.g. ["Save", "Saving…"]), so its width never jumps on press. */
  readonly states: readonly string[]
}

/** A control label that reserves the width of its widest state via CSS ::before without changing textContent or height. */
export const SteadyLabel = memo(function SteadyLabel({ label, states }: SteadyLabelProps) {
  return (
    <span className="steady-label">
      <span className="steady-label-text">{label}</span>
      {states.map(text => (
        <span key={text} className="steady-label-sizer" data-width-of={text} aria-hidden="true" />
      ))}
    </span>
  )
})
