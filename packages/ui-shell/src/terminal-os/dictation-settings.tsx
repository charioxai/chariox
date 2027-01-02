// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Voice is a single Settings section holding both Dictation and Speech output.
// Its controls reuse the window's existing ChoiceRow and the Work editor's key field.
import { memo, useCallback, useEffect, useId, useRef, useState, type FormEvent, type RefObject } from "react"
import { ActionButton } from "../design-system/ActionButton.js"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { OwnerVoiceSettings, VoiceCallsSettings } from "./lazy-surfaces.js"
import {
  type ClientStorage,
  type DictationProvider,
  type DictationRecorder,
  type DictationServiceFailure,
  type DictationStatus,
  type KernelDictation,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type ProviderAccountsRegistry,
} from "@chariox/terminal-domain"
import { DictationServiceError } from "@chariox/terminal-domain/dictation"
import {
  notifyVoiceBargeInChanged,
  readVoiceBargeInEnabled,
  voiceBargeInKey,
  type KernelVoice,
  type VoiceBargeInChoice,
  type VoiceProvider,
  type VoiceStatus,
} from "@chariox/terminal-domain/voice"

import { ActionControl } from "./action-control.js"
import { BetterDictationModel } from "./better-dictation-model.js"
import { useSelectedMachine } from "./selected-machine.js"
import { ChoiceRow, useSlowSetting } from "./choice-row.js"
import { TalkVoiceRow } from "./live-voice-row.js"
import { Icon } from "./icon.js"
import { SecretKeyInput } from "./secret-key-input.js"
import { SETTINGS_COMMAND_EVENT, type SettingsCommandEnvelope } from "./ui-actions/settings-commands.js"
import { reportUiError } from "./ui-error.js"
import { useSpeechStatus } from "./data/use-speech-status.js"
import { useKernelVaultUnlock } from "./use-kernel-vault-unlock.js"
import { useActionFailureNotice } from "./data/data-context.js"
import { formatRollbackReason, useOptimisticAction } from "./data/use-action.js"
import "./press-styles.js"

const dictationLabel = (status: DictationStatus | null): string => {
  if (!status?.configured) return "Not set up"
  switch (status.service) {
    case "local": return "On this machine"
    case "openai": return "OpenAI"
    case "elevenlabs": return "ElevenLabs"
    default: return "Not set up"
  }
}

const languageNames: Readonly<Record<string, string>> = {
  en: "English",
  es: "Spanish",
  fr: "French",
  de: "German",
  pt: "Portuguese",
  it: "Italian",
  nl: "Dutch",
  sv: "Swedish",
  da: "Danish",
  no: "Norwegian",
  fi: "Finnish",
  pl: "Polish",
  cs: "Czech",
  ro: "Romanian",
  hu: "Hungarian",
  tr: "Turkish",
  ja: "Japanese",
  zh: "Chinese",
  ko: "Korean",
  ru: "Russian",
  ar: "Arabic",
}

const languagePresets: readonly { readonly value: string; readonly label: string }[] = [
  { value: "en,es", label: "English + Spanish" },
  { value: "auto", label: "Detect any language" },
  { value: "en", label: "English" },
  { value: "es", label: "Spanish" },
  { value: "fr", label: "French" },
  { value: "de", label: "German" },
  { value: "pt", label: "Portuguese" },
  { value: "it", label: "Italian" },
]

const languageValueOf = (status: Pick<DictationStatus, "languages" | "autoDetect"> | null): string => {
  if (!status) return ""
  if (status.autoDetect) return "auto"
  const normalized = status.languages.map(code => code.trim().toLowerCase()).filter(Boolean)
  if (normalized.length === 2 && normalized.includes("en") && normalized.includes("es")) return "en,es"
  return normalized.join(",")
}

const languageLabelOf = (codes: readonly string[], autoDetect: boolean): string => {
  if (autoDetect) return "Detect any language"
  const normalized = codes.map(code => code.trim().toLowerCase()).filter(Boolean)
  if (normalized.length === 0) return "Detect any language"
  return normalized.map(code => languageNames[code] ?? code.toUpperCase()).join(" + ")
}

const languageOptionsFor = (status: Pick<DictationStatus, "languages" | "autoDetect"> | null) => {
  const currentValue = languageValueOf(status)
  if (!currentValue || languagePresets.some(option => option.value === currentValue)) return languagePresets
  return [{ value: currentValue, label: languageLabelOf(status?.languages ?? [], Boolean(status?.autoDetect)) }, ...languagePresets]
}

const voiceLabel = (status: VoiceStatus | null): string => {
  if (!status?.configured) return "Not set up"
  switch (status.service) {
    case "local": return "Local (Piper)"
    case "openai": return "OpenAI"
    case "elevenlabs": return "ElevenLabs"
    default: return "Not set up"
  }
}

const formatSize = (bytes: number) => `${Math.round(bytes / 1_048_576)} MiB`

export const DictationSettings = memo(function DictationSettings({ dictation, voice, voiceNavigator, callNavigator, openVault, microphone, storage, principal, vaults, kernels, focus }: {
  readonly dictation: KernelDictation
  readonly voice?: KernelVoice | undefined
  readonly voiceNavigator?: Pick<Navigator, "openViewLink"> | undefined
  readonly callNavigator?: Pick<Navigator, "requestKernel"> | undefined
  readonly openVault?: ((kernel: OutlineKernel) => void) | undefined
  readonly microphone?: DictationRecorder | undefined
  readonly storage?: ClientStorage | undefined
  readonly principal?: string | null | undefined
  readonly vaults: ProviderAccountsRegistry
  readonly kernels: readonly OutlineKernel[]
  readonly focus: boolean
}) {
  const root = useRef<HTMLDivElement>(null)
  const [bargeIn, setBargeIn] = useState<VoiceBargeInChoice>(() => (storage && principal && readVoiceBargeInEnabled(storage, principal)) ? "enabled" : "disabled")
  useEffect(() => {
    if (!storage || !principal) return
    setBargeIn(readVoiceBargeInEnabled(storage, principal) ? "enabled" : "disabled")
  }, [storage, principal])
  // The machine is the one the top bar picked: no picker here.
  const selected = useSelectedMachine().kernel
  const kernel = selected ? kernels.find(entry => entry.id === selected.id) : undefined
  const [settledVoiceKernel, setSettledVoiceKernel] = useState<KernelId | null>(null)
  const onVoiceSettled = useCallback((id: KernelId) => { setSettledVoiceKernel(id) }, [])
  const bargeInPending = Boolean(kernel && voice) && settledVoiceKernel !== kernel?.id
  const bargeInSlow = useSlowSetting(bargeInPending)
  return <div ref={root} className="settings-window" data-dictation-settings>
    <h3 className="settings-window-section">Voice</h3>
    {kernel ? <>
      <KernelSettings key={`dictation:${kernel.id}`} root={root} dictation={dictation} vaults={vaults} kernel={kernel} focus={focus} />
      {voice ? <KernelVoiceSettings key={`voice:${kernel.id}`} voice={voice} microphone={microphone} vaults={vaults} kernel={kernel} onSettled={onVoiceSettled} /> : null}
      {callNavigator ? <TalkVoiceRow key={`talk-voice:${kernel.id}`} navigator={callNavigator} kernelId={kernel.id} machineName={kernel.name} openVault={openVault ? () => openVault(kernel) : undefined} /> : null}
      {voiceNavigator ? <VoiceCallsSettings key={kernel.id} voiceNavigator={voiceNavigator} kernel={kernel} /> : null}
    </> : null}
    {voice && storage && principal ? <>
      <hr className="settings-window-rule" />
      <div className="notification-exit-switch device-switch-row">
        <label>
          <span className="settings-kernel-name">Interrupt while speaking</span>
          {bargeInPending ? <>
            {bargeInSlow ? <small className="nav-row-count" data-setting-loading-text="voice-barge-in">Loading…</small> : null}
            <span className="device-switch" data-setting-pending="voice-barge-in" aria-hidden="true" style={{ visibility: "hidden" }} />
          </> : <input type="checkbox" className="device-switch" role="switch" data-voice-barge-in
            checked={bargeIn === "enabled"}
            onChange={event => {
              const next = event.currentTarget.checked ? "enabled" : "disabled"
              setBargeIn(next)
              const saved = storage.write(voiceBargeInKey(principal), next)
              if (!saved.saved) reportUiError("voice.barge-in", saved.reason)
              notifyVoiceBargeInChanged(principal, next)
            }} />}
        </label>
      </div>
      <p className="settings-accounts-note">Start talking to stop the reply.</p>
    </> : null}
  </div>
})

export { DictationSettings as VoiceSettings }

const KernelSettings = memo(function KernelSettings({ root, dictation, vaults, kernel, focus }: { readonly root: RefObject<HTMLDivElement | null>; readonly dictation: KernelDictation; readonly vaults: ProviderAccountsRegistry; readonly kernel: OutlineKernel; readonly focus: boolean }) {
  const kernelId = kernel.id
  const { status, unreadable, unsupported, stale, setStatus, captureEpoch, pause, refresh } = useSpeechStatus(dictation, kernelId, "dictation.status")
  const [predictedService, setPredictedService] = useState<{ readonly configured: boolean; readonly service: DictationProvider | null } | null>(null)
  const [predictedLanguages, setPredictedLanguages] = useState<{ readonly languages: readonly string[]; readonly autoDetect: boolean; readonly languagesChosen: boolean } | null>(null)
  const [busy, setBusy] = useState(false)
  const [replace, setReplace] = useState(false)
  const select = useRef<HTMLButtonElement | null>(null)
  const alive = useRef(true)
  const notifyFailure = useActionFailureNotice()
  const { ask: askUnlock, popup: unlockPopup } = useKernelVaultUnlock(vaults, kernel, "settings", refresh)
  useEffect(() => { alive.current = true; return () => { alive.current = false } }, [])
  useEffect(() => { if (focus && status) select.current?.focus() }, [focus, status !== null])
  const statusRef = useRef(status)
  statusRef.current = status
  const chooseService = useOptimisticAction<[DictationProvider | null], { readonly confirmed: DictationStatus; readonly epoch: number }>("dictation.setup", {
    apply: next => {
      pause()
      setPredictedService({ configured: next !== null, service: next })
      return () => {
        if (alive.current) { setPredictedService(null); refresh() }
      }
    },
    send: async next => {
      const epoch = captureEpoch()
      return { confirmed: await dictation.setService(kernelId, next), epoch }
    },
    onConfirmed: ({ confirmed, epoch }) => {
      setStatus(confirmed, epoch)
      if (!alive.current) return
      setReplace(false)
      setPredictedService(null)
      refresh()
    },
    failureMessage: "Couldn’t change dictation provider",
    failureDetails: () => ({ machineName: kernel.name, revertedTo: dictationLabel(statusRef.current) }),
  })
  const chooseLanguages = useOptimisticAction<[{ readonly languages: readonly string[]; readonly autoDetect: boolean }], { readonly confirmed: DictationStatus; readonly epoch: number }>("dictation.languages", {
    apply: next => {
      pause()
      setPredictedLanguages({ languages: next.languages, autoDetect: next.autoDetect, languagesChosen: true })
      return () => {
        if (alive.current) { setPredictedLanguages(null); refresh() }
      }
    },
    send: async next => {
      const epoch = captureEpoch()
      return { confirmed: await dictation.setLanguages(kernelId, next.languages, next.autoDetect), epoch }
    },
    onConfirmed: ({ confirmed, epoch }) => {
      setStatus(confirmed, epoch)
      if (!alive.current) return
      setPredictedLanguages(null)
      refresh()
    },
    failureMessage: "Couldn’t change dictation languages",
    failureDetails: () => ({
      machineName: kernel.name,
      revertedTo: languageLabelOf(statusRef.current?.languages ?? [], Boolean(statusRef.current?.autoDetect)),
    }),
  })
  const dictationKeyId = useId()
  /** Resolves with true when it failed with `asks`: that is a question to the person and not a failure. */
  const perform = async (work: () => Promise<DictationStatus>, failureMessage: string, asks?: DictationServiceFailure): Promise<boolean> => {
    if (busy) return false
    const epoch = captureEpoch()
    pause()
    setBusy(true)
    try {
      const next = await work()
      setStatus(next, epoch)
      if (alive.current) setReplace(false)
    }
    catch (error) {
      if (asks && error instanceof DictationServiceError && error.failure === asks) return true
      reportUiError("dictation.setup", error)
      notifyFailure?.(formatRollbackReason(failureMessage, error, { machineName: kernel.name }))
    }
    finally { if (alive.current) { setBusy(false); refresh() } }
    return false
  }
  useEffect(() => {
    const host = root.current
    if (!host) return
    const listener = (event: Event) => {
      const envelope = (event as CustomEvent<SettingsCommandEnvelope>).detail
      if (envelope.command.kind !== "dictation" || envelope.command.kernelId !== kernelId) return
      envelope.handled = true
      const cmd = envelope.command
      envelope.pending = perform(() => cmd.action === "download_model" ? dictation.downloadModel(kernelId) : dictation.setService(kernelId, cmd.service ?? null), "Couldn’t update dictation settings").then(() => {})
      envelope.detail = { kernel: kernelId, ...(cmd.action === "set_service" ? { service: cmd.service ?? "none" } : { downloading: true }) }
    }
    host.addEventListener(SETTINGS_COMMAND_EVENT, listener)
    return () => host.removeEventListener(SETTINGS_COMMAND_EVENT, listener)
  })
  const save = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    const field = event.currentTarget.elements.namedItem("apiKey") as HTMLInputElement
    const value = field.value
    field.value = ""
    const vaultKey = status?.vaultKey
    if (value.trim() && vaultKey) void perform(() => dictation.saveKey(kernelId, vaultKey, value), "Couldn’t save dictation key")
  }
  const pending = !status && !unreadable
  const slow = useSlowSetting(pending)
  if (!status && unsupported) return null
  if (!status && unreadable) {
    return (
      <div className="status-row settings-kernel settings-kernel-management-row" role="alert" data-dictation-load-error>
        <span className="settings-kernel-name">Dictation</span>
        <small className="nav-row-count">Could not load dictation settings.</small>
        <ActionButton kind="secondary" className="settings-app-action" data-action="retry-dictation" onClick={refresh}>Try again</ActionButton>
      </div>
    )
  }
  const activeStatus = status
    ? {
      ...status,
      ...(predictedService ? { configured: predictedService.configured, service: predictedService.service } : {}),
      ...(predictedLanguages ?? {}),
    }
    : status
  const service = activeStatus?.configured ? activeStatus.service : ""
  const languageValue = languageValueOf(activeStatus)
  const languageOptions = languageOptionsFor(activeStatus)
  const selectLanguages = (value: string) => {
    const current = activeStatus?.languages ?? []
    if (value === "auto") {
      void chooseLanguages.run({ languages: current, autoDetect: true })
      return
    }
    const next = value.split(",").map(code => code.trim().toLowerCase()).filter(Boolean)
    if (next.length > 0) void chooseLanguages.run({ languages: next, autoDetect: false })
  }
  return <>
    <ChoiceRow action="dictation.configure" label="Dictation" value={activeStatus ? (service ?? "") : "__loading__"} placeholder={slow ? "Loading…" : ""} pending={pending} buttonRef={select} disabled={busy} options={[
      { value: "", label: "Not set up" }, { value: "local", label: "On this machine" }, { value: "openai", label: "OpenAI" }, { value: "elevenlabs", label: "ElevenLabs" },
    ]} change={value => { void chooseService.run(value ? value as DictationProvider : null) }} />
    {activeStatus?.configured ? <ChoiceRow label="Dictation languages" value={languageValue} note={!activeStatus.languagesChosen && !activeStatus.autoDetect ? "device default" : undefined} disabled={busy} options={languageOptions} change={selectLanguages} /> : null}
    {stale ? <p className="settings-accounts-note" role="status" data-dictation-stale="true">Offline — showing last known dictation settings.</p> : null}
    {activeStatus?.configured && activeStatus.service === "local" ? <>
      {activeStatus.model.state === "ready" ? <div className="status-row" role="status"><Icon name="mic" /><span>Speech model downloaded ({formatSize(activeStatus.modelSizeBytes)})</span></div>
        : activeStatus.model.state === "downloading" ? <div className="status-row" role="status"><Icon name="mic" /><span>Downloading ({formatSize(activeStatus.modelSizeBytes)}) — {Math.min(100, Math.floor(activeStatus.model.receivedBytes * 100 / Math.max(1, activeStatus.model.totalBytes)))}%</span></div>
          : <ActionControl action="dictation.configure"><NavRowButton className="nav-row-primary" data-action="download-dictation-model" disabled={busy} onClick={() => { void perform(() => dictation.downloadModel(kernelId), "Couldn’t download speech model") }}><Icon name="mic" /><span>Download ({formatSize(activeStatus.modelSizeBytes)})</span></NavRowButton></ActionControl>}
      {activeStatus.better ? <BetterDictationModel better={activeStatus.better} busy={busy}
        download={mobileData => perform(() => dictation.downloadBetterModel(kernelId, mobileData), "Couldn’t download the better speech model", "mobileData")}
        use={on => { void perform(() => dictation.useBetterModel(kernelId, on), "Couldn’t change the speech model") }} /> : null}
    </> : null}
    {activeStatus?.configured && activeStatus.service !== "local" && !predictedService ? activeStatus.keyState === "locked" ? <ActionControl action="dictation.configure"><NavRowButton className="inner-list-row nav-row-primary" data-action="unlock-vault" onClick={askUnlock}><Icon name="vault" /><span>Vault locked</span></NavRowButton></ActionControl>
      : activeStatus.keyState === "saved" && !replace ? <ActionControl action="dictation.configure"><NavRowButton className="inner-list-row nav-row-primary" data-action="replace-dictation-key" onClick={() => setReplace(true)}>
        <Icon name="vault" /><span>API key · Key in Vault</span><small>Replace</small>
      </NavRowButton></ActionControl> : <form key={`${activeStatus.service}:${activeStatus.vaultKey}`} onSubmit={save}>
        <div className="work-editor-field"><label htmlFor={dictationKeyId}>API key</label><SecretKeyInput id={dictationKeyId} name="apiKey" autoComplete="off" disabled={busy} stripLineBreaks dataAttributes={{ "data-dictation-key": "" }} /></div>
        <div className="dialog-actions"><ActionControl action="dictation.configure"><ActionButton type="submit" kind="inverted" disabled={busy}>Save to Vault</ActionButton></ActionControl></div>
      </form> : null}
    {unlockPopup}
  </>
})

const KernelVoiceSettings = memo(function KernelVoiceSettings({ voice, microphone, vaults, kernel, onSettled }: { readonly voice: KernelVoice; readonly microphone: DictationRecorder | undefined; readonly vaults: ProviderAccountsRegistry; readonly kernel: OutlineKernel; readonly onSettled?: (id: KernelId) => void }) {
  const kernelId = kernel.id
  const { status, unreadable, unsupported, stale, setStatus, captureEpoch, pause, refresh } = useSpeechStatus(voice, kernelId, "voice.status")
  useEffect(() => { if (status !== null || unreadable) onSettled?.(kernelId) }, [kernelId, onSettled, status !== null, unreadable])
  const [predictedService, setPredictedService] = useState<{ readonly configured: boolean; readonly service: VoiceProvider | null } | null>(null)
  const [busy, setBusy] = useState(false)
  const [replace, setReplace] = useState(false)
  const alive = useRef(true)
  const notifyFailure = useActionFailureNotice()
  const { ask: askUnlock, popup: unlockPopup } = useKernelVaultUnlock(vaults, kernel, "settings", refresh)
  useEffect(() => { alive.current = true; return () => { alive.current = false } }, [])
  const statusRef = useRef(status)
  statusRef.current = status
  const chooseService = useOptimisticAction<[VoiceProvider | null], { readonly confirmed: VoiceStatus; readonly epoch: number }>("voice.setup", {
    apply: next => {
      pause()
      setPredictedService({ configured: next !== null, service: next })
      return () => {
        if (alive.current) { setPredictedService(null); refresh() }
      }
    },
    send: async next => {
      const epoch = captureEpoch()
      return { confirmed: await voice.setService(kernelId, next), epoch }
    },
    onConfirmed: ({ confirmed, epoch }) => {
      setStatus(confirmed, epoch)
      if (!alive.current) return
      setReplace(false)
      setPredictedService(null)
      refresh()
    },
    failureMessage: "Couldn’t change speech output provider",
    failureDetails: () => ({ machineName: kernel.name, revertedTo: voiceLabel(statusRef.current) }),
  })

  const voiceKeyId = useId()
  const perform = async (work: () => Promise<VoiceStatus>, failureMessage: string) => {
    if (busy) return
    const epoch = captureEpoch()
    pause()
    setBusy(true)
    try {
      const next = await work()
      setStatus(next, epoch)
      if (alive.current) setReplace(false)
    }
    catch (error) { reportUiError("voice.setup", error); notifyFailure?.(formatRollbackReason(failureMessage, error, { machineName: kernel.name })) }
    finally { if (alive.current) { setBusy(false); refresh() } }
  }

  const save = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    const field = event.currentTarget.elements.namedItem("apiKey") as HTMLInputElement
    const value = field.value
    field.value = ""
    const vaultKey = status?.vaultKey
    if (value.trim() && vaultKey) void perform(() => voice.saveKey(kernelId, vaultKey, value), "Couldn’t save speech output key")
  }

  const pending = !status && !unreadable
  const slow = useSlowSetting(pending)
  if (!status && unsupported) return null
  if (!status && unreadable) {
    return <>
      <hr className="settings-window-rule" data-voice-settings />
      <div className="status-row settings-kernel settings-kernel-management-row" role="alert" data-voice-load-error>
        <span className="settings-kernel-name">Speech output</span>
        <small className="nav-row-count">Could not load speech output settings.</small>
        <ActionButton kind="secondary" className="settings-app-action" data-action="retry-voice" onClick={refresh}>Try again</ActionButton>
      </div>
    </>
  }
  const activeStatus = status && predictedService ? { ...status, configured: predictedService.configured, service: predictedService.service } : status
  const service = activeStatus?.configured ? activeStatus.service : ""
  const localSupported = activeStatus?.localSupported !== false
  const speechOptions = [
    { value: "", label: "Not set up" },
    ...(localSupported || service === "local" ? [{ value: "local", label: "On this machine (Piper)" }] : []),
    { value: "openai", label: "OpenAI" },
    { value: "elevenlabs", label: "ElevenLabs" },
  ]
  return <>
    <hr className="settings-window-rule" data-voice-settings />
    <ChoiceRow label="Speech output" value={activeStatus ? (service ?? "") : "__loading__"} placeholder={slow ? "Loading…" : ""} pending={pending} disabled={busy} options={speechOptions} change={value => { void chooseService.run(value ? value as VoiceProvider : null) }} />
    {stale ? <p className="settings-accounts-note" role="status" data-voice-stale="true">Offline — showing last known speech output settings.</p> : null}
    {activeStatus?.configured && activeStatus.service === "local" && !localSupported ? <div className="status-row" role="status">Local Piper voice is not supported on this platform.</div> : null}
    {activeStatus?.configured && activeStatus.service === "local" && localSupported ? <>
      {activeStatus.model.state === "ready" ? <div className="status-row" role="status"><Icon name="mic" /><span>Local voice downloaded ({formatSize(activeStatus.modelSizeBytes)})</span></div>
        : activeStatus.model.state === "downloading" ? <div className="status-row" role="status"><Icon name="mic" /><span>Downloading ({formatSize(activeStatus.modelSizeBytes)}) — {Math.min(100, Math.floor(activeStatus.model.receivedBytes * 100 / Math.max(1, activeStatus.model.totalBytes)))}%</span></div>
          : <NavRowButton className="nav-row-primary" data-action="download-voice-model" disabled={busy} onClick={() => { void perform(() => voice.downloadModel(kernelId), "Couldn’t download local voice model") }}><Icon name="mic" /><span>Download ({formatSize(activeStatus.modelSizeBytes)})</span></NavRowButton>}
    </> : null}
    {activeStatus?.configured && activeStatus.service !== "local" && !predictedService ? activeStatus.keyState === "locked" ? <NavRowButton className="inner-list-row nav-row-primary" data-action="unlock-voice-vault" onClick={askUnlock}><Icon name="vault" /><span>Vault locked</span></NavRowButton>
      : activeStatus.keyState === "saved" && !replace ? <NavRowButton className="inner-list-row nav-row-primary" data-action="replace-voice-key" onClick={() => setReplace(true)}>
        <Icon name="vault" /><span>API key · Key in Vault</span><small>Replace</small>
      </NavRowButton> : <form key={`${activeStatus.service}:${activeStatus.vaultKey}`} onSubmit={save}>
        <div className="work-editor-field"><label htmlFor={voiceKeyId}>API key</label><SecretKeyInput id={voiceKeyId} name="apiKey" autoComplete="off" disabled={busy} stripLineBreaks dataAttributes={{ "data-voice-key": "" }} /></div>
        <div className="dialog-actions"><ActionButton type="submit" kind="inverted" disabled={busy}>Save to Vault</ActionButton></div>
      </form> : null}
    {status?.ownerVoice ? <OwnerVoiceSettings voice={voice} microphone={microphone} kernel={kernel} recordedAtMs={status.ownerVoice.recordedAtMs} pause={pause} refresh={refresh} changed={setStatus} /> : null}
    {unlockPopup}
  </>
})
