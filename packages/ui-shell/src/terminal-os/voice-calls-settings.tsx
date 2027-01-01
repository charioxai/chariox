// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Phone calls policy & modem status inside Settings -> Voice.
import { ActionButton } from "../design-system/ActionButton.js"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useEffect, useMemo, useRef, useState, type FormEvent } from "react"
import { formatQuietHoursClock, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { formatDialNumber } from "@chariox/terminal-domain/phone"
import {
  CallServiceError,
  inboundRules,
  kernelCallsFor,
  normalizeE164,
  validateQuietHours,
  type CallPolicy,
  type CallStatus,
  type InboundRule,
  type KernelCalls,
  type QuietHours,
} from "@chariox/terminal-domain/voice/kernel-calls"

import { ChoiceRow, useSlowSetting } from "./choice-row.js"
import { useSpeechStatus } from "./data/use-speech-status.js"
import { Icon } from "./icon.js"
import { reportUiError } from "./ui-error.js"
import "./press-styles.js"

const DEFAULT_QUIET_HOURS: QuietHours = { start_hour: 22, start_minute: 0, end_hour: 7, end_minute: 0 }
const INBOUND_RULE_OPTIONS = inboundRules.map(rule => ({ value: rule.id, label: rule.label }))
const MAX_CALL_DURATION_OPTIONS = [5, 10, 30, 60].map(minutes => ({ value: String(minutes * 60), label: `${minutes} min` }))
const EMPTY_NUMBERS: readonly string[] = []

function plainCallSaveError(error: unknown): string {
  if (error instanceof CallServiceError) {
    switch (error.failure) {
      case "invalidNumber": return "Check the phone number format (+ followed by country code and digits) and try again."
      case "invalidPolicy": return "Check the call policy values and try again."
      case "policyDenied": return "This call setting is not allowed by the current policy."
      case "noModem": return "No cellular modem is available on this machine."
      case "kernelOutdated": return "Update this machine to change phone call settings."
      case "kernelUnreachable": return "Could not reach this machine. Check its connection and try again."
      default: return "Could not save call settings. Please try again."
    }
  }
  return "Could not save call settings. Please try again."
}

const pad2 = (value: number) => String(value).padStart(2, "0")
const formatTime = (hour: number, minute: number) => `${pad2(hour)}:${pad2(minute)}`

function parseTime(value: string): { readonly hour: number; readonly minute: number } | null {
  const match = /^([01]\d|2[0-3]):([0-5]\d)$/.exec(value.trim())
  if (!match) return null
  return { hour: Number(match[1]), minute: Number(match[2]) }
}

const quietHoursKey = (hours: QuietHours | null) =>
  hours ? `${hours.start_hour}:${hours.start_minute}-${hours.end_hour}:${hours.end_minute}` : null

export const VoiceCallsSettings = memo(function VoiceCallsSettings({ calls, voiceNavigator, kernel }: {
  readonly calls?: KernelCalls | undefined
  readonly voiceNavigator?: Pick<Navigator, "openViewLink"> | undefined
  readonly kernel: OutlineKernel
}) {
  const resolved = useMemo(() => calls ?? (voiceNavigator ? kernelCallsFor(voiceNavigator) : undefined), [calls, voiceNavigator])
  if (!resolved) return null
  return <VoiceCallsSettingsInner key={kernel.id} calls={resolved} cacheOwner={voiceNavigator ?? resolved} kernel={kernel} />
})

const VoiceCallsSettingsInner = memo(function VoiceCallsSettingsInner({ calls, cacheOwner, kernel }: {
  readonly calls: KernelCalls
  readonly cacheOwner: object
  readonly kernel: OutlineKernel
}) {
  const kernelId = kernel.id
  const { status, unreadable, unsupported, hidden, stale, setStatus, captureEpoch, pause, refresh } =
    useSpeechStatus<CallStatus & { readonly model?: never }>(calls, kernelId, "calls.status", cacheOwner)
  const [busy, setBusy] = useState(false)
  const [saveError, setSaveError] = useState<string | null>(null)
  const initialQuiet = status?.policy.quiet_hours ?? null
  const [quietStart, setQuietStart] = useState(() => initialQuiet ? formatTime(initialQuiet.start_hour, initialQuiet.start_minute) : "22:00")
  const [quietEnd, setQuietEnd] = useState(() => initialQuiet ? formatTime(initialQuiet.end_hour, initialQuiet.end_minute) : "07:00")
  const [quietError, setQuietError] = useState<string | null>(null)
  const lastQuietKey = useRef<string | null>(quietHoursKey(initialQuiet))
  const alive = useRef(true)

  useEffect(() => {
    alive.current = true
    return () => { alive.current = false }
  }, [])

  const syncDrafts = (next: CallStatus) => {
    const hours = next.policy.quiet_hours
    lastQuietKey.current = quietHoursKey(hours)
    if (hours) {
      setQuietStart(formatTime(hours.start_hour, hours.start_minute))
      setQuietEnd(formatTime(hours.end_hour, hours.end_minute))
    }
    setQuietError(null)
  }

  useEffect(() => {
    if (!status) return
    const key = quietHoursKey(status.policy.quiet_hours)
    if (key === lastQuietKey.current) return
    syncDrafts(status)
  }, [status])

  const savePolicy = async (nextPolicy: CallPolicy): Promise<boolean> => {
    if (busy) return false
    const epoch = captureEpoch()
    pause()
    setBusy(true)
    setSaveError(null)
    try {
      const updated = await calls.setPolicy(kernelId, nextPolicy)
      setStatus(updated, epoch)
      if (alive.current) syncDrafts(updated)
      return true
    } catch (error) {
      reportUiError("calls.policy", error)
      if (alive.current) {
        setSaveError(plainCallSaveError(error))
      }
      return false
    } finally {
      if (alive.current) {
        setBusy(false)
        refresh()
      }
    }
  }

  const pending = !hidden && !status && !unreadable
  const slow = useSlowSetting(pending)
  if (hidden) return null
  if (!status && unsupported) return null
  if (!status && unreadable) {
    return (
      <>
        <hr className="settings-window-rule" />
        <div className="status-row settings-kernel settings-kernel-management-row" role="alert" data-calls-load-error>
          <span className="settings-kernel-name">Phone calls</span>
          <small className="nav-row-count">Could not load phone settings.</small>
          <button type="button" className="button-secondary settings-app-action" data-action="calls-retry" onClick={refresh}>Try again</button>
        </div>
      </>
    )
  }

  const policy = status?.policy ?? null
  const modems = status?.modems ?? null
  const activeCalls = status?.active_calls ?? []
  const locked = busy || !policy

  const onQuietHoursSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    if (!policy) return
    const start = parseTime(quietStart)
    const end = parseTime(quietEnd)
    if (!start || !end) {
      setQuietError("Enter start and end times as HH:MM (00:00–23:59).")
      return
    }
    const candidate: QuietHours = {
      start_hour: start.hour,
      start_minute: start.minute,
      end_hour: end.hour,
      end_minute: end.minute,
    }
    const valid = validateQuietHours(candidate)
    if (!valid.ok) {
      setQuietError(valid.error)
      return
    }
    setQuietError(null)
    void savePolicy({ ...policy, quiet_hours: valid.value })
  }

  return (
    <div data-voice-calls-settings style={{ display: "grid", gap: "var(--density-gap)" }}>
      <hr className="settings-window-rule" />
      <h3 className="settings-window-section">Phone calls</h3>
      {stale ? <p className="settings-accounts-note" role="status" data-calls-stale="true">Offline — showing last known phone settings.</p> : null}

      {modems === null ? (
        <div className="inner-list-row nav-row nav-row-compact" data-calls-modem-status="loading" aria-hidden={!slow}>
          <span className="settings-kernel-name">{slow ? "Loading…" : "\u00a0"}</span>
        </div>
      ) : modems.length === 0 ? (
        <div className="inner-list-row nav-row nav-row-compact" role="status" data-calls-modem-status="none">
          <Icon name="info" />
          <span>No cellular modem detected on this machine</span>
        </div>
      ) : (
        modems.map(modem => (
          <div key={modem.modem_id} className="inner-list-row nav-row nav-row-compact" role="status" data-calls-modem-status="present" data-modem-id={modem.modem_id}>
            <Icon name="bolt" />
            <span className="settings-kernel-name">{modem.model || `Modem ${modem.modem_id}`}</span>
            <small className="nav-row-count">Watching</small>
          </div>
        ))
      )}

      {saveError ? (
        <div className="inner-list-row nav-row nav-row-compact" role="alert" data-calls-save-error>{saveError}</div>
      ) : null}

      {activeCalls.length > 0 ? (
        <div data-calls-active style={{ display: "grid", gap: "var(--density-pad-block)" }}>
          {activeCalls.map(call => (
            <div key={call.call_id} className="nav-row-action">
              <div className="inner-list-row nav-row nav-row-compact voice-calls-active-row">
                <span className="settings-kernel-name">{call.number ?? "Unknown caller"}</span>
                <small style={{ color: "var(--muted)", whiteSpace: "nowrap" }}>{call.direction} · {call.state}</small>
              </div>
              <ToolbarButton
                className="nav-row-trailing-action"
                style={{ opacity: 1, pointerEvents: "auto" }}
                data-action="hangup-call"
                label={`Hang up ${call.number ?? "Unknown caller"}`}
                disabled={busy}
                onClick={() => {
                  if (busy) return
                  const epoch = captureEpoch()
                  pause()
                  setBusy(true)
                  void calls.hangupCall(kernelId, call.call_id)
                    .then(() => calls.status(kernelId))
                    .then(next => {
                      setStatus(next, epoch)
                      if (alive.current) syncDrafts(next)
                    })
                    .catch(error => {
                      reportUiError("calls.hangup", error)
                      if (alive.current) setSaveError("Could not confirm the call ended. Check Phone and try again.")
                    })
                    .finally(() => {
                      if (alive.current) {
                        setBusy(false)
                        refresh()
                      }
                    })
                }}
              >
                <Icon name="close" />
              </ToolbarButton>
            </div>
          ))}
        </div>
      ) : null}

      <div data-calls-inbound-rule>
        <ChoiceRow
          label="Inbound calls"
          value={policy ? policy.inbound_rule : "__loading__"}
          placeholder={slow ? "Loading…" : ""}
          pending={!policy}
          disabled={busy}
          options={INBOUND_RULE_OPTIONS}
          change={value => { if (policy) void savePolicy({ ...policy, inbound_rule: value as InboundRule }) }}
        />
      </div>

      <NavRowButton
        role="switch"
        aria-checked={policy ? policy.quiet_hours !== null : undefined}
        className="inner-list-row nav-row-compact"
        data-calls-quiet-hours-toggle
        data-setting-loading={!policy ? "true" : undefined}
        disabled={locked}
        onClick={() => {
          if (!policy) return
          const next = policy.quiet_hours ? null : DEFAULT_QUIET_HOURS
          void savePolicy({ ...policy, quiet_hours: next })
        }}
      >
        <span className="settings-kernel-name">Quiet hours</span>
        <small className="nav-row-count">
          {!policy
            ? (slow ? "Loading…" : "")
            : policy.quiet_hours
              ? `${formatQuietHoursClock(policy.quiet_hours.start_hour, policy.quiet_hours.start_minute)}–${formatQuietHoursClock(policy.quiet_hours.end_hour, policy.quiet_hours.end_minute)}`
              : "Off"}
        </small>
        <span data-menu-anchor><Icon name="chevron" className="choice-row-chevron" /></span>
      </NavRowButton>

      {policy?.quiet_hours ? (
        <form onSubmit={onQuietHoursSubmit} data-calls-quiet-hours-form>
          <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr)", alignItems: "end", gap: "var(--density-gap)" }}>
            <label className="work-editor-field">
              <span>Start</span>
              <input
                type="time"
                aria-label="Quiet hours start"
                value={quietStart}
                disabled={busy}
                data-calls-quiet-start
                onChange={event => { setQuietStart(event.currentTarget.value); setQuietError(null) }}
              />
            </label>
            <label className="work-editor-field">
              <span>End</span>
              <input
                type="time"
                aria-label="Quiet hours end"
                value={quietEnd}
                disabled={busy}
                data-calls-quiet-end
                onChange={event => { setQuietEnd(event.currentTarget.value); setQuietError(null) }}
              />
            </label>
          </div>
          {quietError ? <div className="inner-list-row nav-row nav-row-compact" role="alert" data-calls-quiet-error>{quietError}</div> : null}
          <div className="work-editor-actions">
            <button type="submit" className="work-editor-save" disabled={busy} data-calls-quiet-save>Save quiet hours</button>
          </div>
        </form>
      ) : null}

      <ChoiceRow label="Max call duration" value={policy ? String(policy.max_call_duration_secs) : "__loading__"}
        options={MAX_CALL_DURATION_OPTIONS}
        placeholder={policy ? (policy.max_call_duration_secs % 60 === 0 ? `${policy.max_call_duration_secs / 60} min` : `${policy.max_call_duration_secs} s`) : (slow ? "Loading…" : "")}
        pending={!policy}
        disabled={busy} change={value => { if (policy) void savePolicy({ ...policy, max_call_duration_secs: Number(value) }) }} />

      <NumberListEditor
        kind="allowlist"
        title="Allowed numbers"
        placeholder="+14155552671"
        numbers={policy?.allowlist ?? EMPTY_NUMBERS}
        busy={locked}
        pending={!policy}
        onAdd={async number => {
          if (!policy) return false
          if (policy.allowlist.includes(number)) return true
          return savePolicy({ ...policy, allowlist: [...policy.allowlist, number] })
        }}
        onRemove={number => {
          if (policy) void savePolicy({ ...policy, allowlist: policy.allowlist.filter(entry => entry !== number) })
        }}
      />

      <NumberListEditor
        kind="blocklist"
        title="Blocked numbers"
        placeholder="+14155550199"
        numbers={policy?.blocklist ?? EMPTY_NUMBERS}
        busy={locked}
        pending={!policy}
        onAdd={async number => {
          if (!policy) return false
          if (policy.blocklist.includes(number)) return true
          return savePolicy({ ...policy, blocklist: [...policy.blocklist, number] })
        }}
        onRemove={number => {
          if (policy) void savePolicy({ ...policy, blocklist: policy.blocklist.filter(entry => entry !== number) })
        }}
      />
    </div>
  )
})

const NumberListEditor = memo(function NumberListEditor({ kind, title, placeholder, numbers, busy, pending = false, onAdd, onRemove }: {
  readonly kind: "allowlist" | "blocklist"
  readonly title: string
  readonly placeholder: string
  readonly numbers: readonly string[]
  readonly busy: boolean
  readonly pending?: boolean
  readonly onAdd: (number: string) => Promise<boolean>
  readonly onRemove: (number: string) => void
}) {
  const [draft, setDraft] = useState("")
  const [error, setError] = useState<string | null>(null)

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    const normalized = normalizeE164(draft)
    if (!normalized.ok) {
      setError(normalized.error)
      return
    }
    if (numbers.includes(normalized.value)) {
      setError(`${formatDialNumber(normalized.value)} is already in this list.`)
      return
    }
    setError(null)
    void onAdd(normalized.value).then(saved => {
      if (saved) setDraft("")
    })
  }

  return (
    <div data-calls-list={kind} style={{ display: "grid", gap: "var(--density-pad-block)" }}>
      <form className="settings-inline-add" onSubmit={submit}>
        <label className="work-editor-field">
          <span>{title}</span>
          <input
            type="tel"
            autoComplete="off"
            spellCheck={false}
            placeholder={formatDialNumber(placeholder)}
            value={draft}
            disabled={busy}
            data-setting-loading={pending ? "true" : undefined}
            data-calls-input={kind}
            onChange={event => { setDraft(event.currentTarget.value); setError(null) }}
          />
        </label>
        <ActionButton kind="secondary" type="submit" disabled={busy || !draft.trim()} data-calls-add={kind}>+ Add</ActionButton>
      </form>
      {error ? <div className="inner-list-row nav-row nav-row-compact" role="alert" data-calls-list-error={kind}>{error}</div> : null}
      {numbers.length > 0 ? (
        <div className="settings-kernels" aria-label={title}>
          {numbers.map(number => (
            <div key={number} className="nav-row-action" data-calls-number={number}>
              <div className="inner-list-row nav-row nav-row-compact">
                <span className="settings-kernel-name">{formatDialNumber(number)}</span>
              </div>
              <ToolbarButton
                className="nav-row-trailing-action"
                style={{ opacity: 1, pointerEvents: "auto" }}
                data-calls-remove={kind}
                label={`Remove ${formatDialNumber(number)} from ${title.toLowerCase()}`}
                disabled={busy}
                onClick={() => onRemove(number)}
              >
                <Icon name="trash" />
              </ToolbarButton>
            </div>
          ))}
        </div>
      ) : null}
    </div>
  )
})
