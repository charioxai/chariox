// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo, useRef } from "react"
import { type PhoneContact } from "@chariox/terminal-domain"
import { formatDialNumber, matchContactForNumber, normalizeDialNumber } from "@chariox/terminal-domain/phone"
import { Icon } from "../../icon.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { PhoneKeypad } from "./phone-keypad.js"

export const PhoneDialpad = memo(function PhoneDialpad({
  value,
  contacts,
  busy,
  onChange,
  onCall,
}: {
  readonly value: string
  readonly contacts: readonly PhoneContact[]
  readonly busy: boolean
  readonly onChange: (next: string) => void
  readonly onCall: (number: string) => void
}) {
  const surfaceRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(surfaceRef, true, "button:not(:disabled):not(.phone-key)")
  const normalized = normalizeDialNumber(value)
  const matched = normalized ? matchContactForNumber(normalized, contacts) : null

  return (
    <div ref={surfaceRef} className="phone-surface" data-phone-dialpad>
      <div>
        <div className="phone-dial-display">
          <input
            type="tel"
            className="phone-dial-input"
            aria-label="Phone number"
            placeholder="Enter number"
            value={formatDialNumber(value)}
            onChange={event => onChange(normalizeDialNumber(event.target.value))}
            onKeyDown={event => {
              if (event.key === "Enter" && normalized && !busy) onCall(normalized)
            }}
          />
          {value.length > 0 ? (
            <ActionButton
              kind="secondary"
              aria-label="Delete last digit"
              data-action="phone-backspace"
              onClick={() => onChange(value.slice(0, -1))}
            >
              <Icon name="backspace" />
            </ActionButton>
          ) : null}
        </div>
        <div className="phone-dial-match" data-phone-dial-match>
          {matched ? matched.name : ""}
        </div>
      </div>

      <PhoneKeypad mode="dial" press={digit => onChange(value + digit)} />

      <div className="phone-dial-actions">
        <ActionButton kind="success"
          data-solid="true"
          aria-label={busy ? "Calling…" : "Call"}
          data-action="phone-place-call"
          disabled={!normalized || busy}
          onClick={() => onCall(normalized)}
        >
          <Icon name="phone" />
        </ActionButton>
      </div>
    </div>
  )
})
