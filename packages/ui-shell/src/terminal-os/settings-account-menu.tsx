// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The options of one account, opened from its ⋮ and placed beside it: Use by default, Sign in, Usage alert, Use on another machine, Rename and Remove.
// Renaming, Usage alert and Use on another machine turn the menu in place, as the Room's "Edit name" does.
import { Button } from "../design-system/Button.js"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { Switch } from "../design-system/Switch.js"
import { memo, useEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import type { UsageAlertRule, UsageAlertUnit } from "@chariox/terminal-domain"

import { cancelPhoneField, PhoneSheet } from "./phone-sheet.js"
import { ensureSettingsAccountsStyles } from "./settings-accounts-styles.js"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { Icon } from "./icon.js"
import "./press-styles.js"

export type AccountMenuChoice = "default" | "sign-in" | "remove"
export type AccountCopyTarget = { readonly id: string; readonly name: string }

const MAX_WINDOW_PERCENT = 100
const MAX_SPEND_USD = 1_000_000

export const AccountMenu = memo(function AccountMenu({ trigger, name, chosen, usable, alert, alertUnit = "window_percent", copyTargets = [], onChoose, onCopyTo, onRename, onSetAlert, onClose }: {
  readonly trigger: HTMLElement
  readonly name: string
  readonly chosen: boolean
  readonly usable: boolean
  readonly alert?: UsageAlertRule
  readonly alertUnit?: UsageAlertUnit
  readonly copyTargets?: readonly AccountCopyTarget[]
  readonly onChoose: (choice: AccountMenuChoice) => void
  readonly onCopyTo?: (targetKernelId: string) => void
  readonly onRename: (label: string, everywhere: boolean) => void
  readonly onSetAlert?: (unit: UsageAlertUnit, threshold: number | null) => Promise<void>
  readonly onClose: () => void
}) {
  const menu = useRef<HTMLDivElement | null>(null)
  const compact = useCompact()
  const [subview, setSubview] = useState<"main" | "rename" | "alert" | "copy">("main")
  const canCopy = usable && copyTargets.length > 0 && Boolean(onCopyTo)
  // The target picker goes back to the menu when its last target disconnects.
  const shown = subview === "copy" && !canCopy ? "main" : subview
  const subviewRef = useRef(shown)
  subviewRef.current = shown
  const [draft, setDraft] = useState(alert ? String(alert.threshold) : "")
  const [everywhere, setEverywhere] = useState(true)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  // UI Rule 5: Esc inside an inline field or copy target picker cancels only that step, leaving the menu open.
  useEffect(() => {
    const doc = trigger.ownerDocument
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || subviewRef.current === "main") return
      if (!menu.current?.contains(event.target as Node) && !menu.current?.contains(doc.activeElement)) return
      event.preventDefault()
      event.stopImmediatePropagation()
      setDraft(alert ? String(alert.threshold) : "")
      setError(null)
      setSubview("main")
    }
    doc.addEventListener("keydown", onKeyDown, true)
    return () => doc.removeEventListener("keydown", onKeyDown, true)
  }, [trigger, alert])
  useChoiceMenu(trigger, menu, onClose, shown)
  useFastTouchTap(menu, compact, ".nav-row, .account-alert-btn, .device-switch, .device-switch-row > label", ".room-window-settings-menu")
  useEffect(() => { ensureSettingsAccountsStyles() }, [])
  const unit: UsageAlertUnit = alert?.unit ?? alertUnit
  const unitSuffix = unit === "spend_usd" ? "$" : "%"
  const host = trigger.closest<HTMLElement>(".shell") ?? trigger.ownerDocument.body
  return createPortal(
    <div ref={menu} className="session-flyout-panel room-window-settings-menu" role="menu" aria-label={`${name} options`} data-account-menu>
      <PhoneSheet back={shown !== "main" ? () => setSubview("main") : onClose} onHome={onClose} opener={trigger} deferFocus={compact} />
      {shown === "rename" ? (
        <form className="room-name-form account-rename-form" onSubmit={event => { event.preventDefault(); const label = (event.currentTarget.elements.namedItem("label") as HTMLInputElement).value.trim(); if (label) onRename(label, everywhere) }}>
          <input onKeyDown={event => cancelPhoneField(event, () => setSubview("main"))} name="label" defaultValue={name} aria-label="Account name" data-cancel-field-on-escape maxLength={80} autoComplete="off" autoFocus />
          <div className="device-switch-row">
            <label>
              <span>Change it everywhere</span>
              <Switch className="device-switch" data-account-rename-everywhere checked={everywhere} onChange={event => setEverywhere(event.currentTarget.checked)} />
            </label>
          </div>
          <div className="account-rename-actions">
            <Button type="submit" variant="secondary" className="account-alert-btn" data-action="save-account-rename">Save</Button>
          </div>
        </form>
      ) : shown === "alert" && onSetAlert ? (
        <form className="account-alert-form" data-account-alert-form noValidate onSubmit={event => {
          event.preventDefault()
          if (saving) return
          const trimmed = draft.trim()
          let threshold: number | null = null
          if (trimmed === "") {
            if (!alert) {
              setError(null)
              onClose()
              return
            }
          } else {
            const parsed = Number(trimmed)
            const max = unit === "spend_usd" ? MAX_SPEND_USD : MAX_WINDOW_PERCENT
            if (!Number.isFinite(parsed) || parsed <= 0 || parsed > max) {
              setError(
                unit === "spend_usd"
                  ? "Enter an amount above 0 and up to $1,000,000."
                  : "Enter a percent above 0 and up to 100.",
              )
              return
            }
            threshold = parsed
          }
          setSaving(true)
          setError(null)
          void onSetAlert(unit, threshold).then(
            () => onClose(),
            err => {
              reportUiError("usage-alert.account.save", err)
              setError("Could not save notification threshold.")
              setSaving(false)
            },
          )
        }}>
          <div className="account-alert-row">
            <input
              type="number"
              min="0"
              max={unit === "spend_usd" ? String(MAX_SPEND_USD) : String(MAX_WINDOW_PERCENT)}
              step="any"
              className="account-alert-input"
              aria-label={`Notify above (${unitSuffix})`}
              data-account-alert-input
              data-cancel-field-on-escape
              placeholder="Off"
              value={draft}
              disabled={saving}
              autoFocus
              onChange={event => { setDraft(event.target.value); if (error) setError(null) }}
              onKeyDown={event => cancelPhoneField(event, () => { setDraft(alert ? String(alert.threshold) : ""); setError(null); setSubview("main") })}
            />
            <span>{unitSuffix}</span>
            <button type="submit" className="account-alert-btn" data-action="save-account-alert" disabled={saving}>Set</button>
            {alert ? <button type="button" className="account-alert-btn" data-action="clear-account-alert" disabled={saving} onClick={() => {
              setSaving(true)
              setError(null)
              void onSetAlert(unit, null).then(
                () => onClose(),
                err => {
                  reportUiError("usage-alert.account.clear", err)
                  setError("Could not clear notification threshold.")
                  setSaving(false)
                },
              )
            }}>Clear</button> : null}
          </div>
          {error ? <p className="account-alert-error" role="alert">{error}</p> : null}
        </form>
      ) : shown === "copy" ? (
        <>
          {copyTargets.map(target => (
            <NavRowButton key={target.id} className="nav-row-primary" role="menuitem" data-account-copy-target={target.id} onClick={() => onCopyTo?.(target.id)}>
              <Icon name="desktop" /><span>{target.name}</span>
            </NavRowButton>
          ))}
        </>
      ) : (
        <>
          {!chosen ? <NavRowButton className="nav-row-primary" role="menuitem" data-account-action="default" disabled={!usable} data-tooltip={!usable ? "Sign in before using this account by default" : undefined} onClick={() => onChoose("default")}><Icon name="star" /><span>Use by default</span></NavRowButton> : null}
          <NavRowButton className="nav-row-primary" role="menuitem" data-account-action="sign-in" onClick={() => onChoose("sign-in")}><Icon name="popout" /><span>Sign in</span></NavRowButton>
          {onSetAlert ? <NavRowButton className="nav-row-primary" role="menuitem" data-account-action="usage-alert" onClick={() => { setDraft(alert ? String(alert.threshold) : ""); setError(null); setSubview("alert") }}><Icon name="bell" /><span>{alert ? "Edit usage alert" : "Usage alert"}</span></NavRowButton> : null}
          {onCopyTo && copyTargets.length > 0 ? <NavRowButton className="nav-row-primary" role="menuitem" data-account-action="copy" disabled={!canCopy} data-tooltip={!usable ? "Sign in before using this account on another machine" : undefined} onClick={() => setSubview("copy")}><Icon name="copy" /><span>Use on another machine</span></NavRowButton> : null}
          <NavRowButton className="nav-row-primary" role="menuitem" data-account-action="rename" onClick={() => { setEverywhere(true); setSubview("rename") }}><Icon name="edit" /><span>Rename</span></NavRowButton>
          <NavRowButton className="nav-row-primary danger" role="menuitem" data-account-action="remove" onClick={() => onChoose("remove")}><Icon name="trash" /><span>Remove account</span></NavRowButton>
        </>
      )}
    </div>,
    host,
  )
})
