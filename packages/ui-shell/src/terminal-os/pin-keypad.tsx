// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ReactNode } from "react"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { pinKeypadTypeStyles } from "./phone-type-styles.js"

// The owner of the input handles each key. The pad never holds the PIN.
const letters = ["", "ABC", "DEF", "GHI", "JKL", "MNO", "PQRS", "TUV", "WXYZ"]

export const PinKeypad = memo(function PinKeypad({ disabled, press, left, right }: {
  readonly disabled: boolean
  readonly press: (digit: string) => void
  readonly left: ReactNode
  readonly right: ReactNode
}) {
  useHeadStyle("pin-keypad", pinPadStyles)
  const key = (digit: string, label: string) => (
    <ToolbarButton key={digit} className="device-lock-key" label={digit}
      data-lock-key={digit}
      disabled={disabled} onClick={() => press(digit)}>
      <span className="device-lock-key-digit">{digit}</span>
      <span className="device-lock-key-letters" aria-hidden="true">{label}</span>
    </ToolbarButton>
  )
  return <div className="device-lock-keypad" role="group" aria-label="PIN keypad">
    {letters.map((label, index) => key(String(index + 1), label))}
    {left}
    {key("0", "")}
    {right}
  </div>
})

export const pinPadStyles = pinKeypadTypeStyles + `
.terminal-os :is(.shell, .device-lock-screen) .device-lock-keypad {
  display: grid;
  grid-template-columns: repeat(3, calc(var(--px) * 72));
  justify-content: center;
  gap: calc(var(--px) * 14) calc(var(--px) * 20);
}
.terminal-os :is(.shell, .device-lock-screen) .device-lock-keypad .device-lock-key.device-lock-key {
  width: calc(var(--px) * 72);
  height: calc(var(--px) * 72);
  min-width: calc(var(--px) * 72);
  min-height: calc(var(--px) * 72);
  padding: 0;
  border-radius: 50%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: calc(var(--px) * 1);
  background: var(--card-glass);
  backdrop-filter: var(--frost);
  -webkit-backdrop-filter: var(--frost);
  border: var(--px) solid var(--edge);
  box-shadow: var(--glass-shine-top);
  color: var(--ink);
  font-weight: 600;
}
.terminal-os :is(.shell, .device-lock-screen) .device-lock-keypad .device-lock-key-digit {
  line-height: 1;
  font-weight: 400;
  font-variant-numeric: tabular-nums;
}
.terminal-os :is(.shell, .device-lock-screen) .device-lock-keypad .device-lock-key-letters {
  line-height: 1;
  letter-spacing: 0.14em;
  color: var(--muted);
  font-weight: 600;
  min-height: calc(var(--px) * 11);
}
.terminal-os :is(.shell, .device-lock-screen) .device-lock-keypad .device-lock-key-action.device-lock-key-action {
  background: transparent;
  border-color: transparent;
  box-shadow: none;
  font-weight: 600;
}
`
warmHeadStyle("pin-keypad", pinPadStyles)
