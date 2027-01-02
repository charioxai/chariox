// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 534 + Row 537: clickable context-window circle dropdown showing context window, agent total usage,
// burn rate (window % for subscriptions, currency for credit accounts), tokens/h, and person-set usage
// notification threshold. Loaded lazily on first click.
import { memo, useEffect, useRef, useState, type FormEvent } from "react"
import { OpenArea } from "../design-system/OpenArea.js"
import { createPortal } from "react-dom"
import type {
  AgentContextView,
  AgentRef,
  AgentUsageSnapshot,
  Navigator,
  UsageAlertRule,
  UsageAlertUnit,
} from "@chariox/terminal-domain"
import { agentConsumptionView } from "@chariox/terminal-domain/dist/usage-consumption-view.js"
import { sendUsageAlert } from "./data/use-usage-alert.js"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import "./press-styles.js"

const MAX_PERCENT_PER_HOUR = 10_000
const MAX_USD_PER_HOUR = 1_000_000

export const AgentUsageMenu = memo(function AgentUsageMenu({
  anchor,
  context,
  consumption,
  alert,
  navigator,
  agent,
  alertsSupported = false,
  onSaved,
  onSetAlert,
  onClose,
}: {
  readonly anchor: HTMLElement
  readonly context: AgentContextView | null
  readonly consumption: AgentUsageSnapshot["consumption"]
  readonly alert?: UsageAlertRule
  readonly navigator?: Navigator
  readonly agent?: AgentRef | null
  readonly alertsSupported?: boolean
  readonly onSaved?: () => void
  readonly onSetAlert?: (unit: UsageAlertUnit, threshold: number | null) => Promise<UsageAlertRule | null>
  readonly onClose: () => void
}) {
  const panel = useRef<HTMLDivElement>(null)
  const compact = useCompact()
  const inputRef = useRef<HTMLInputElement>(null)
  const saveAlert = onSetAlert ?? (alertsSupported && navigator && agent ? async (unit: UsageAlertUnit, threshold: number | null) => {
    const rule = await sendUsageAlert(navigator, agent.kernelId, { target: { kind: "agent", session_id: agent.sessionId, agent_id: agent.agentId }, unit, threshold })
    onSaved?.()
    return rule
  } : undefined)
  useChoiceMenu(anchor, panel, onClose, true, "auto")
  useFastTouchTap(panel, compact, ".agent-usage-alert-btn", ".agent-usage-menu")
  const view = agentConsumptionView(consumption)
  const unit: UsageAlertUnit = alert?.unit === "usd_per_hour" || (!alert && consumption?.unit_kind === "credit")
    ? "usd_per_hour"
    : "percent_per_hour"
  const unitSuffix = unit === "usd_per_hour" ? "$/h" : "%/h"
  const savedText = alert ? String(alert.threshold) : ""
  const [draft, setDraft] = useState(savedText)
  const [dirty, setDirty] = useState(false)
  const [confirmedText, setConfirmedText] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    if (confirmedText !== null) {
      if (savedText === confirmedText) setConfirmedText(null)
      return
    }
    if (!dirty) setDraft(savedText)
  }, [savedText, dirty, confirmedText])

  const activeSavedText = confirmedText ?? savedText

  // UI Rule 5: Esc inside the inline threshold field cancels only that field, leaving the menu open.
  useEffect(() => {
    const doc = anchor.ownerDocument
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      if (doc.activeElement !== inputRef.current && event.target !== inputRef.current) return
      event.preventDefault()
      event.stopImmediatePropagation()
      setDraft(activeSavedText)
      setDirty(false)
      setError(null)
      inputRef.current?.blur()
    }
    doc.addEventListener("keydown", onKeyDown, true)
    return () => doc.removeEventListener("keydown", onKeyDown, true)
  }, [anchor, activeSavedText])

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (!saveAlert || saving) return
    const trimmed = draft.trim()
    let threshold: number | null = null
    if (trimmed === "") {
      if (!alert && !confirmedText) {
        setError(null)
        setDirty(false)
        inputRef.current?.blur()
        return
      }
    } else {
      const parsed = Number(trimmed)
      const max = unit === "usd_per_hour" ? MAX_USD_PER_HOUR : MAX_PERCENT_PER_HOUR
      if (!Number.isFinite(parsed) || parsed <= 0 || parsed > max) {
        setError(
          unit === "usd_per_hour"
            ? "Enter a rate above 0 and up to $1,000,000/h, or leave blank to turn off."
            : "Enter a rate above 0 and up to 10,000 %/h, or leave blank to turn off.",
        )
        return
      }
      threshold = parsed
    }
    setSaving(true)
    setError(null)
    try {
      const updated = await saveAlert(unit, threshold)
      const nextText = updated ? String(updated.threshold) : ""
      setDraft(nextText)
      setConfirmedText(nextText)
      setDirty(false)
      inputRef.current?.blur()
    } catch (err) {
      reportUiError("usage-alert.agent.save", err)
      setError("Could not save notification threshold.")
    } finally {
      setSaving(false)
    }
  }

  const clear = async () => {
    if (!saveAlert || saving) return
    setSaving(true)
    setError(null)
    try {
      await saveAlert(unit, null)
      setDraft("")
      setConfirmedText("")
      setDirty(false)
    } catch (err) {
      reportUiError("usage-alert.agent.clear", err)
      setError("Could not clear notification threshold.")
    } finally {
      setSaving(false)
    }
  }

  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  return createPortal(
    <div ref={panel} className="provider-menu provider-usage-menu agent-usage-menu" role="menu" tabIndex={-1} aria-label="Agent usage" data-agent-usage-menu>
      <div className="provider-account-list">
        {context ? <div className="provider-account" data-agent-usage-context>
          <span className="provider-account-copy"><span className="provider-account-name">Context</span></span>
          <span className="provider-account-usage">{context.percent} · {context.title}</span>
          <span className="provider-usage-track" aria-hidden="true"><span style={{ width: context.percent }} /></span>
        </div> : null}
        {view ? <>
          {view.totalText || view.rateText ? <div className="provider-account" data-agent-usage-unit>
            <span className="provider-account-copy"><span className="provider-account-name">{view.unitLabel}</span></span>
            <span className="provider-account-usage">{[view.totalText, view.rateText].filter(Boolean).join(" · ")}</span>
          </div> : null}
          <div className="provider-account" data-agent-usage-tokens>
            <span className="provider-account-copy"><span className="provider-account-name">Tokens</span></span>
            <span className="provider-account-usage">{view.tokensText} · {view.tokensRateText}</span>
          </div>
        </> : null}
        {saveAlert ? (
          <form className="agent-usage-alert" data-agent-usage-alert noValidate onSubmit={event => void submit(event)}>
            <span className="provider-account-name">Notify above</span>
            <div className="agent-usage-alert-row">
              <input
                ref={inputRef}
                type="number"
                min="0"
                max={unit === "usd_per_hour" ? String(MAX_USD_PER_HOUR) : String(MAX_PERCENT_PER_HOUR)}
                step="any"
                className="agent-usage-alert-input"
                aria-label={`Notify above (${unitSuffix})`}
                data-agent-usage-alert-input
                data-cancel-field-on-escape
                placeholder="Off"
                value={draft}
                disabled={saving}
                onChange={event => { setDraft(event.target.value); setDirty(true); setConfirmedText(null); if (error) setError(null) }}
                onKeyDown={event => {
                  if (event.key === "Escape") {
                    event.preventDefault()
                    event.stopPropagation()
                    setDraft(activeSavedText)
                    setDirty(false)
                    setError(null)
                    inputRef.current?.blur()
                  }
                }}
              />
              <span className="agent-usage-alert-unit">{unitSuffix}</span>
              <button type="submit" className="agent-usage-alert-btn" data-action="save-usage-alert" disabled={saving}>Set</button>
              {alert || confirmedText ? <OpenArea className="agent-usage-alert-btn" data-action="clear-usage-alert" disabled={saving} onClick={() => void clear()}>Clear</OpenArea> : null}
            </div>
            {error ? <p className="agent-usage-alert-error" role="alert" data-agent-usage-alert-error>{error}</p> : null}
          </form>
        ) : null}
      </div>
    </div>,
    host,
  )
})

export default AgentUsageMenu
