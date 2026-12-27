// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Phone calls policy & modem status inside Settings -> Voice.
import { ActionButton } from "../design-system/ActionButton.js"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useEffect, useMemo, useRef, useState, type FormEvent } from "react"
import { type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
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

import { ChoiceRow } from "./choice-row.js"
import { Icon } from "./icon.js"
import { reportUiError } from "./ui-error.js"

const DEFAULT_QUIET_HOURS: QuietHours = { start_hour: 22, start_minute: 0, end_hour: 7, end_minute: 0 }
const INBOUND_RULE_OPTIONS = inboundRules.map(rule => ({ value: rule.id, label: rule.label }))
const MAX_CALL_DURATION_OPTIONS = [5, 10, 30, 60].map(minutes => ({ value: String(minutes * 60), label: `${minutes} min` }))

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

export const VoiceCallsSettings = memo(function VoiceCallsSettings({ calls, voiceNavigator, kernel }: {
  readonly calls?: KernelCalls | undefined
  readonly voiceNavigator?: Pick<Navigator, "openViewLink"> | undefined
  readonly kernel: OutlineKernel
}) {
  const resolved = useMemo(() => calls ?? (voiceNavigator ? kernelCallsFor(voiceNavigator) : undefined), [calls, voiceNavigator])
  if (!resolved) return null
  return <VoiceCallsSettingsInner key={kernel.id} calls={resolved} kernel={kernel} />
})

const VoiceCallsSettingsInner = memo(function VoiceCallsSettingsInner({ calls, kernel }: {
  readonly calls: KernelCalls
  readonly kernel: OutlineKernel
}) {
  const kernelId = kernel.id
  const [status, setStatus] = useState<CallStatus | null>(null)
  const [unreadable, setUnreadable] = useState(false)
  const [busy, setBusy] = useState(false)
  const [quietStart, setQuietStart] = useState("22:00")
  const [quietEnd, setQuietEnd] = useState("07:00")
  const [quietError, setQuietError] = useState<string | null>(null)
  const alive = useRef(true)
  const confirmedStatusRef = useRef<CallStatus | null>(null)
  const policySeqRef = useRef(0)
  const confirmedSeqRef = useRef(0)
  const pendingPoliciesRef = useRef<Array<{ readonly seq: number; readonly key: keyof CallPolicy; readonly patch: Partial<CallPolicy> }>>([])

  useEffect(() => {
    alive.current = true
    return () => { alive.current = false }
  }, [])

  const syncDrafts = (next: CallStatus) => {
    if (next.policy.quiet_hours) {
      setQuietStart(formatTime(next.policy.quiet_hours.start_hour, next.policy.quiet_hours.start_minute))
      setQuietEnd(formatTime(next.policy.quiet_hours.end_hour, next.policy.quiet_hours.end_minute))
    }
    setQuietError(null)
  }

  const composePolicy = (base: CallPolicy): CallPolicy => {
    let composed = base
    for (const entry of pendingPoliciesRef.current) composed = { ...composed, ...entry.patch }
    return composed
  }

  const recomposeVisibleStatus = () => {
    const confirmed = confirmedStatusRef.current
    if (!confirmed || !alive.current) return
    const nextStatus: CallStatus = { ...confirmed, policy: composePolicy(confirmed.policy) }
    setStatus(nextStatus)
    syncDrafts(nextStatus)
  }

  useEffect(() => {
    let cancelled = false
    confirmedStatusRef.current = null
    policySeqRef.current = 0
    confirmedSeqRef.current = 0
    pendingPoliciesRef.current = []
    setStatus(null)
    setUnreadable(false)
    setSaveError(null)
    void calls.status(kernelId).then(
      next => {
        if (cancelled || !alive.current) return
        confirmedStatusRef.current = next
        setStatus(next)
        setUnreadable(false)
        syncDrafts(next)
      },
      error => {
        if (cancelled || !alive.current) return
        reportUiError("calls.status", error)
        setUnreadable(true)
      },
    )
    return () => { cancelled = true }
  }, [calls, kernelId])

  const [saveError, setSaveError] = useState<string | null>(null)
  const savePolicyPatch = async <K extends keyof CallPolicy>(key: K, value: CallPolicy[K]): Promise<boolean> => {
    const confirmed = confirmedStatusRef.current
    if (!confirmed) return false
    const seq = ++policySeqRef.current
    const patch = { [key]: value } as Partial<CallPolicy>
    // A newer edit to the same field supersedes any still-pending edit to that field; edits to other fields compose.
    pendingPoliciesRef.current = [...pendingPoliciesRef.current.filter(entry => entry.key !== key), { seq, key, patch }]
    const nextPolicy = composePolicy(confirmed.policy)
    setSaveError(null)
    recomposeVisibleStatus()
    try {
      const updated = await calls.setPolicy(kernelId, nextPolicy)
      if (!alive.current) return true
      pendingPoliciesRef.current = pendingPoliciesRef.current.filter(entry => entry.seq !== seq)
      if (seq >= confirmedSeqRef.current) {
        confirmedSeqRef.current = seq
        confirmedStatusRef.current = updated
      }
      recomposeVisibleStatus()
      return true
    } catch (error) {
      reportUiError("calls.policy", error)
      if (!alive.current) return false
      const wasActive = pendingPoliciesRef.current.some(entry => entry.seq === seq)
      if (wasActive) {
        pendingPoliciesRef.current = pendingPoliciesRef.current.filter(entry => entry.seq !== seq)
        recomposeVisibleStatus()
        setSaveError(plainCallSaveError(error))
      }
      return false
    }
  }

  if (unreadable) return <div role="alert">Could not load phone settings. Check the machine connection and reopen Voice.</div>
  if (!status) return null

  const { policy, modems, active_calls: activeCalls } = status

  const onQuietHoursSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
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
    void savePolicyPatch("quiet_hours", valid.value)
  }

  return (
    <div data-voice-calls-settings style={{ display: "grid", gap: "var(--density-gap)" }}>
      <hr className="settings-window-rule" />
      <h3 className="settings-window-section">Phone calls</h3>

      {modems.length === 0 ? (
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
              <div className="inner-list-row nav-row nav-row-compact" style={{ paddingRight: "calc(var(--density-pad-inline) * 4)" }}>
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
                  setBusy(true)
                  void calls.hangupCall(kernelId, call.call_id)
                    .then(() => calls.status(kernelId))
                    .then(next => { if (alive.current) { setStatus(next); syncDrafts(next) } })
                    .catch(error => {
                      reportUiError("calls.hangup", error)
                      if (alive.current) setSaveError("Could not confirm the call ended. Check Phone and try again.")
                    })
                    .finally(() => { if (alive.current) setBusy(false) })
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
          value={policy.inbound_rule}
          disabled={busy}
          options={INBOUND_RULE_OPTIONS}
          change={value => { void savePolicyPatch("inbound_rule", value as InboundRule) }}
        />
      </div>

      <NavRowButton
        role="switch"
        aria-checked={policy.quiet_hours !== null}
        className="inner-list-row nav-row-compact"
        data-calls-quiet-hours-toggle
        disabled={busy}
        onClick={() => {
          const next = policy.quiet_hours ? null : DEFAULT_QUIET_HOURS
          void savePolicyPatch("quiet_hours", next)
        }}
      >
        <span className="settings-kernel-name">Quiet hours</span>
        <small className="nav-row-count">
          {policy.quiet_hours
            ? `${formatTime(policy.quiet_hours.start_hour, policy.quiet_hours.start_minute)}–${formatTime(policy.quiet_hours.end_hour, policy.quiet_hours.end_minute)}`
            : "Off"}
        </small>
      </NavRowButton>

      {policy.quiet_hours ? (
        <form onSubmit={onQuietHoursSubmit} data-calls-quiet-hours-form>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "var(--density-gap)" }}>
            <label className="work-editor-field">
              <span>Quiet hours start (HH:MM)</span>
              <input
                type="time"
                value={quietStart}
                disabled={busy}
                data-calls-quiet-start
                onChange={event => { setQuietStart(event.currentTarget.value); setQuietError(null) }}
              />
            </label>
            <label className="work-editor-field">
              <span>Quiet hours end (HH:MM)</span>
              <input
                type="time"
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

      <ChoiceRow label="Max call duration" value={String(policy.max_call_duration_secs)}
        options={MAX_CALL_DURATION_OPTIONS}
        placeholder={policy.max_call_duration_secs % 60 === 0 ? `${policy.max_call_duration_secs / 60} min` : `${policy.max_call_duration_secs} s`}
        disabled={busy} change={value => void savePolicyPatch("max_call_duration_secs", Number(value))} />

      <NumberListEditor
        kind="allowlist"
        title="Allowed numbers"
        placeholder="+14155552671"
        numbers={policy.allowlist}
        busy={busy}
        onAdd={async number => {
          if (policy.allowlist.includes(number)) return true
          return savePolicyPatch("allowlist", [...policy.allowlist, number])
        }}
        onRemove={number => {
          void savePolicyPatch("allowlist", policy.allowlist.filter(entry => entry !== number))
        }}
      />

      <NumberListEditor
        kind="blocklist"
        title="Blocked numbers"
        placeholder="+14155550199"
        numbers={policy.blocklist}
        busy={busy}
        onAdd={async number => {
          if (policy.blocklist.includes(number)) return true
          return savePolicyPatch("blocklist", [...policy.blocklist, number])
        }}
        onRemove={number => {
          void savePolicyPatch("blocklist", policy.blocklist.filter(entry => entry !== number))
        }}
      />
    </div>
  )
})

const NumberListEditor = memo(function NumberListEditor({ kind, title, placeholder, numbers, busy, onAdd, onRemove }: {
  readonly kind: "allowlist" | "blocklist"
  readonly title: string
  readonly placeholder: string
  readonly numbers: readonly string[]
  readonly busy: boolean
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
