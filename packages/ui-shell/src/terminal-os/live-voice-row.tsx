// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared Live/Standard live-voice row used for both Calls ("Agent voice in calls") and Talk ("Voice in Talk").
import { memo, useEffect, useMemo, useRef, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { ChoiceRow, useSlowSetting } from "./choice-row.js"
import {
  readLiveVoice,
  saveLiveVoice,
  type LiveVoiceChoice,
  type LiveVoiceScope,
  type LiveVoiceStatus,
} from "./data/live-voice.js"
import { useOptimisticAction } from "./data/use-action.js"
import { useSpeechStatus } from "./data/use-speech-status.js"
import "./press-styles.js"

type Mode = LiveVoiceChoice["mode"]
const options: readonly { readonly value: Mode; readonly label: string }[] = [
  { value: "auto", label: "Live" },
  { value: "off", label: "Standard" },
]
const labelOf = (mode: Mode | undefined) => options.find(option => option.value === mode)?.label

export const LiveVoiceRow = memo(function LiveVoiceRow({
  scope,
  label,
  failureMessage,
  noteAttr,
  unlockAction,
  navigator,
  kernelId,
  machineName,
  openVault,
  lastCallFailure,
}: {
  readonly scope: LiveVoiceScope
  readonly label: "Agent voice in calls" | "Voice in Talk"
  readonly failureMessage: string
  readonly noteAttr: "data-call-agent-voice-note" | "data-talk-voice-note"
  readonly unlockAction: "unlock-call-voice-vault" | "unlock-talk-voice-vault"
  readonly navigator: Pick<Navigator, "requestKernel">
  readonly kernelId: KernelId
  readonly machineName?: string | null | undefined
  readonly openVault?: (() => void) | undefined
  readonly lastCallFailure?: string | null | undefined
}) {
  const source = useMemo(() => ({ status: (id: KernelId) => readLiveVoice(navigator, id, scope) }), [navigator, scope])
  const { status, unreadable, unsupported, hidden, setStatus, captureEpoch, pause, refresh } = useSpeechStatus<LiveVoiceStatus & { readonly model?: never }>(source, kernelId, "voice.status", navigator, scope)
  const [predicted, setPredicted] = useState<Mode | null>(null)
  const alive = useRef(true)
  useEffect(() => { alive.current = true; return () => { alive.current = false } }, [])
  const saved = useRef(status)
  saved.current = status
  const choose = useOptimisticAction<[LiveVoiceChoice], { readonly kept: LiveVoiceChoice; readonly epoch: number }>("voice.setup", {
    apply: next => {
      pause()
      setPredicted(next.mode)
      return () => { if (alive.current) { setPredicted(null); refresh() } }
    },
    send: async next => {
      const epoch = captureEpoch()
      return { kept: await saveLiveVoice(navigator, kernelId, next, scope), epoch }
    },
    onConfirmed: ({ kept, epoch }) => {
      setStatus(previous => previous && { ...previous, choice: kept }, epoch)
      if (!alive.current) return
      setPredicted(null)
      refresh()
    },
    failureMessage,
    failureDetails: () => ({ machineName, revertedTo: labelOf(saved.current?.choice?.mode) }),
  })
  const choice = status?.choice
  const pending = !hidden && !status && !unreadable
  const slow = useSlowSetting(pending)
  if (hidden) return null
  if (!status && unreadable) {
    if (unsupported) return null
    const isCall = scope === "call"
    return (
      <div
        className="status-row settings-kernel settings-kernel-management-row"
        role="alert"
        {...(isCall ? { "data-call-voice-load-error": "" } : { "data-talk-voice-load-error": "" })}
      >
        <span className="settings-kernel-name">{label}</span>
        <small className="nav-row-count">{isCall ? "Could not load agent voice in calls." : "Could not load voice in Talk."}</small>
        <button
          type="button"
          className="button-secondary settings-app-action"
          data-action={isCall ? "retry-call-voice" : "retry-talk-voice"}
          onClick={refresh}
        >
          Try again
        </button>
      </div>
    )
  }
  if (status && !choice) return null
  if (!status || !choice) {
    return (
      <ChoiceRow
        label={label}
        value="__loading__"
        placeholder={slow ? "Loading…" : ""}
        pending={true}
        disabled={false}
        options={options}
        change={() => {}}
      />
    )
  }
  const mode = predicted ?? choice.mode
  const locked = status.key === "locked", missing = status.key === "missing"
  const lastCall = status.key === "saved" ? (lastCallFailure ?? null) : null
  const note = locked ? "Vault locked" : missing ? "no API key" : lastCall?.includes("no API credit") ? "no credit" : undefined
  const noteProps = noteAttr === "data-call-agent-voice-note" ? { "data-call-agent-voice-note": "" } : { "data-talk-voice-note": "" }
  const renderNote = (inMenu: boolean, close?: () => void) => {
    if (mode === "off") return null
    const noteClass = inMenu ? "menu-status-note" : "call-agent-settings-note"
    if (locked) {
      return <>
        <p className={noteClass} {...noteProps}>Standard is used until the Vault is unlocked.</p>
        {!inMenu && openVault ? <button type="button" className="button-secondary" data-action={unlockAction} onClick={() => { close?.(); openVault() }}>{runtimeCardCopy.vault_unlock.phone_unlock}</button> : null}
      </>
    }
    if (missing) return <p className={noteClass} {...noteProps}>Standard is used until your {status.service} API key is saved.</p>
    if (lastCall) return <p className={noteClass} {...noteProps}>Last call: {lastCall}</p>
    return null
  }
  const lockedRowAction = locked && mode !== "off" && openVault
    ? { label: "Vault locked", ariaLabel: runtimeCardCopy.vault_unlock.phone_unlock, dataAction: unlockAction, onClick: openVault }
    : undefined
  return (
    <ChoiceRow
      label={label}
      value={mode}
      note={lockedRowAction ? undefined : (mode === "auto" ? note : undefined)}
      noteAction={lockedRowAction}
      disabled={false}
      menuFooter={close => renderNote(true, close)}
      options={options}
      change={next => { if (next !== mode) void choose.run({ ...choice, mode: next as Mode }) }}
    />
  )
})

export const TalkVoiceRow = memo(function TalkVoiceRow({ navigator, kernelId, machineName, openVault }: {
  readonly navigator: Pick<Navigator, "requestKernel">
  readonly kernelId: KernelId
  readonly machineName?: string | null | undefined
  readonly openVault?: (() => void) | undefined
}) {
  return <LiveVoiceRow
    scope="talk"
    label="Voice in Talk"
    failureMessage="Couldn’t change the voice in Talk"
    noteAttr="data-talk-voice-note"
    unlockAction="unlock-talk-voice-vault"
    navigator={navigator}
    kernelId={kernelId}
    machineName={machineName}
    openVault={openVault}
  />
})
