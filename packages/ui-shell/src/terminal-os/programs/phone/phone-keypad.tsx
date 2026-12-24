// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { PhoneKey } from "../../../design-system/PhoneKey.js"
import { memo, useRef, type ReactNode } from "react"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"

const keypadKeys: readonly { readonly digit: string; readonly letters: string }[] = [
  { digit: "1", letters: "" },
  { digit: "2", letters: "ABC" },
  { digit: "3", letters: "DEF" },
  { digit: "4", letters: "GHI" },
  { digit: "5", letters: "JKL" },
  { digit: "6", letters: "MNO" },
  { digit: "7", letters: "PQRS" },
  { digit: "8", letters: "TUV" },
  { digit: "9", letters: "WXYZ" },
  { digit: "*", letters: "" },
  { digit: "0", letters: "+" },
  { digit: "#", letters: "" },
]

const keypadStyles = `
.terminal-os .phone-keypad { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: calc(var(--px) * 10); }
.terminal-os .phone-key { display: grid; place-items: center; align-content: center; gap: var(--px); min-height: calc(var(--px) * 54); border: var(--px) solid var(--edge); border-radius: var(--button-curve); background: var(--card-glass); box-shadow: var(--glass-shine-top); color: var(--ink); font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .phone-key:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .phone-key:active:not(:disabled) { background: var(--surface-selected); }
.terminal-os .phone-key:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
.terminal-os .phone-key-digit { font-weight: 650; line-height: 1.1; font-variant-numeric: tabular-nums; }
.terminal-os .phone-key-letters { color: var(--muted); letter-spacing: .08em; line-height: 1; }
@media (max-width: 700px) {
  .terminal-os .phone-key { min-height: calc(var(--px) * 58); }
}
`
warmHeadStyle("phone-keypad", keypadStyles)

type KeypadMode = { readonly mode: "dial" | "dtmf" } | {
  readonly mode: "sim"
  readonly disabled: boolean
  readonly clear: ReactNode
  readonly backspace: ReactNode
}

// SIM entry only emits digits and leaves the input in the sheet's control.
export const PhoneKeypad = memo(function PhoneKeypad(props: KeypadMode & { readonly press: (digit: string) => void }) {
  useHeadStyle("phone-keypad", keypadStyles)
  const padRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(padRef, true, "button.phone-key:not(:disabled)")
  const { mode, press } = props
  const label = mode === "dial" ? "Dial keypad" : mode === "sim" ? "SIM keypad" : "In-call keypad"
  return <div ref={padRef} className="phone-keypad" role="group" aria-label={label}>
    {keypadKeys.map(({ digit, letters }) => {
      if (props.mode === "sim" && digit === "*") return props.clear
      if (props.mode === "sim" && digit === "#") return props.backspace
      const hint = mode === "sim" && digit === "0" ? "" : letters
      return <PhoneKey key={digit}
        data-dial-key={mode === "dial" ? digit : undefined}
        data-dtmf-key={mode === "dtmf" ? digit : undefined}
        data-sim-key={mode === "sim" ? digit : undefined}
        aria-label={mode === "dtmf" ? `Send tone ${digit}` : mode === "dial" && hint ? `${digit} ${hint}` : digit}
        disabled={props.mode === "sim" && props.disabled}
        onClick={() => press(digit)}>
        <span className="phone-key-digit">{digit}</span>
        {hint && <span className="phone-key-letters">{hint}</span>}
      </PhoneKey>
    })}
  </div>
})
