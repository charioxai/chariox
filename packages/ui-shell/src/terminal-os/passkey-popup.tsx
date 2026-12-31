// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Chariox passkey prompt: critical approvals, access grants and sudo. The
// kernel sends it to every client of the person; the first answer closes it
// everywhere. It opens by itself because a run is waiting, and closing it only
// hides it: the agent pane keeps a stripe that brings it back.
import { TextField } from "../design-system/TextField.js"
import { SelectField } from "../design-system/SelectField.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState } from "react"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"

import { kernelSudoWindowFieldsMinimumProtocolVersion, sudoCardContent } from "@chariox/terminal-domain"
import { exceedsVaultSecretLimit, isPaymentCardInteraction } from "@chariox/terminal-domain/passkeys/passkey-prompts"
import { approvalCountdown } from "@chariox/terminal-domain"
import { UNTIL_AGENT_EXITS, type AccessLifetime } from "@chariox/terminal-domain"
import type { InteractionPasskeyProof, InteractionSecretAnswer } from "@chariox/terminal-domain"
import type { KernelId, PasskeyPopupEntry, PasskeyPopupState } from "@chariox/terminal-domain"
import { createStore, kernelsResource, storeCatalogResource } from "@chariox/terminal-domain"
import { appInstallDisplayName, appInstallSummary } from "@chariox/terminal-domain/passkeys/app-install"
import { appInstallVoiceAccess, appInstallVoiceCapabilities, bindInstalledAppVoiceProvider, filterVoiceProvidersForApp, queryKernelVoiceProviders, type VoiceCapabilityProvider } from "@chariox/terminal-domain/passkeys/app-install-voice"
import { useOptionalResource } from "./data/use-resource.js"
import { resolveAccessCardCopy, splitAccessRequester } from "./access-card-copy.js"
import { interactionCardStyles } from "./interaction-card-styles.js"
import { AppIconArtwork } from "./app-icon.js"
import { Overlay } from "./overlay.js"
import { installInteractionCardStyles } from "./shell-sheets.js"
import { useCardOnScreen } from "./passkey-card-on-screen.js"
import { usePasskeyHub } from "./passkey-context.js"
import { useStore } from "./use-store.js"

installInteractionCardStyles(interactionCardStyles)

const noInstallFailures = createStore<readonly never[]>([])

const fillCardCopy = (template: string, values: Readonly<Record<string, string>>): string =>
  template.replace(/\{(\w+)\}/g, (_, key: string) => values[key] ?? "")

/** Fixed text for the kernel's passkey refusals; other errors stay generic. */
const refusals: Readonly<Record<string, string>> = {
  PASSKEY_ALREADY_ANSWERED: "This passkey request was already answered.",
  PASSKEY_REJECTED: "That passkey is not correct.",
  PASSKEY_RATE_LIMITED: "Too many wrong passkeys. Try again later.",
  PASSKEY_UNAVAILABLE: "The machine needs its vault passphrase to check passkeys.",
  PASSKEY_REQUIRED: "Enter your Chariox passkey to approve.",
  PASSKEY_NOT_ACCEPTED: "Only a Chariox terminal can submit the passkey.",
}
const refusalText = (error: unknown): string => {
  const message = error instanceof Error ? error.message : String(error)
  const code = Object.keys(refusals).find(candidate => message.includes(candidate))
  return code ? refusals[code]! : "The machine did not confirm this answer. Try again."
}

export const PasskeyPopup = memo(function PasskeyPopup({ state, machineName }: { readonly state: PasskeyPopupState; readonly machineName?: (kernelId: string) => string | undefined }) {
  const hub = usePasskeyHub()
  const installFailures = useStore(hub?.installFailures ?? noInstallFailures)
  // A prompt the person closed stays closed until they ask for it or a new one arrives.
  const [hidden, setHidden] = useState<ReadonlySet<string>>(new Set())
  const [shown, setShown] = useState<string | null>(null)
  const [settled, setSettled] = useState<string | null>(null)
  const [pending, setPending] = useState(false)
  // The key of the prompt whose field holds a Vault value over the limit; Send waits until it is shorter.
  const [overLimit, setOverLimit] = useState<string | null>(null)
  const [error, setError] = useState<{ readonly key: string; readonly text: string } | null>(null)
  // Configured kernel voice providers loaded for the current App install card, plus the owner's selected provider.
  const [voiceProvidersByKey, setVoiceProvidersByKey] = useState<Readonly<Record<string, { readonly status: "loading" | "ready"; readonly providers: readonly VoiceCapabilityProvider[] }>>>({})
  const [selectedVoiceByKey, setSelectedVoiceByKey] = useState<Readonly<Record<string, string>>>({})
  const answering = useRef(false)
  const focusNonce = useRef(0)
  useEffect(() => {
    if (!state.focus || state.focus.nonce === focusNonce.current) return
    focusNonce.current = state.focus.nonce
    const key = state.focus.key
    setHidden(previous => { const next = new Set(previous); next.delete(key); return next })
    setShown(key)
  }, [state.focus])
  const entries = state.entries.filter(entry => entry.key !== settled)
  const open = entries.filter(entry => !hidden.has(entry.key))
  const entry = open.find(item => item.key === shown) ?? open[0]
  useCardOnScreen(entry, open, true)
  if (!entry) {
    const failure = installFailures[0]
    if (!failure) return null
    // An approved install that did not start is told once, with the reason, and then it is the owner's to dismiss.
    const dismiss = () => hub?.dismissInstallFailure(failure.requestId)
    return (
      <Overlay key={failure.requestId} label={failure.heading} className="app-popup short-sheet" layer="app-popup-layer passkey-popup-layer" dismissible={false} onClose={dismiss}>
        <div data-app-install-failure={failure.requestId}>
          <div className="app-popup-body">
            <p className="interaction-message" role="alert">{failure.reason}</p>
            <p className="passkey-popup-meta">{failure.heading}</p>
            <div className="dialog-actions"><ActionButton kind="inverted" data-app-install-failure-ok onClick={dismiss}>OK</ActionButton></div>
          </div>
        </div>
      </Overlay>
    )
  }
  const hide = () => setHidden(previous => new Set(previous).add(entry.key))
  return (
    <PasskeyPopupActive
      entry={entry}
      open={open}
      hub={hub}
      settled={settled}
      pending={pending}
      overLimit={overLimit}
      error={error}
      voiceProvidersByKey={voiceProvidersByKey}
      selectedVoiceByKey={selectedVoiceByKey}
      answering={answering}
      machineName={machineName}
      onHide={hide}
      onShown={setShown}
      onSettled={setSettled}
      setPending={setPending}
      setOverLimit={setOverLimit}
      setError={setError}
      setVoiceProvidersByKey={setVoiceProvidersByKey}
      setSelectedVoiceByKey={setSelectedVoiceByKey}
    />
  )
})

const PasskeyPopupActive = memo(function PasskeyPopupActive({
  entry,
  open,
  hub,
  settled,
  pending,
  overLimit,
  error,
  voiceProvidersByKey,
  selectedVoiceByKey,
  answering,
  machineName,
  onHide,
  onShown,
  onSettled,
  setPending,
  setOverLimit,
  setError,
  setVoiceProvidersByKey,
  setSelectedVoiceByKey,
}: {
  readonly entry: PasskeyPopupEntry
  readonly open: readonly PasskeyPopupEntry[]
  readonly hub: ReturnType<typeof usePasskeyHub>
  readonly settled: string | null
  readonly pending: boolean
  readonly overLimit: string | null
  readonly error: { readonly key: string; readonly text: string } | null
  readonly voiceProvidersByKey: Readonly<Record<string, { readonly status: "loading" | "ready"; readonly providers: readonly VoiceCapabilityProvider[] }>>
  readonly selectedVoiceByKey: Readonly<Record<string, string>>
  readonly answering: { current: boolean }
  readonly machineName?: (kernelId: string) => string | undefined
  readonly onHide: () => void
  readonly onShown: (key: string) => void
  readonly onSettled: (key: string) => void
  readonly setPending: (value: boolean) => void
  readonly setOverLimit: (value: string | null) => void
  readonly setError: (value: { readonly key: string; readonly text: string } | null) => void
  readonly setVoiceProvidersByKey: (update: (previous: Readonly<Record<string, { readonly status: "loading" | "ready"; readonly providers: readonly VoiceCapabilityProvider[] }>>) => Readonly<Record<string, { readonly status: "loading" | "ready"; readonly providers: readonly VoiceCapabilityProvider[] }>>) => void
  readonly setSelectedVoiceByKey: (update: (previous: Readonly<Record<string, string>>) => Readonly<Record<string, string>>) => void
}) {
  const key = entry.key
  const needsVoiceCapabilities = Boolean(
    entry.prompt.kind === "app_install"
    && entry.prompt.appInstall
    && entry.prompt.appInstall.operation !== "update"
    && appInstallVoiceCapabilities(entry.prompt.appInstall).length > 0,
  )
  const entryOrigin = entry.origin
  const storeCatalogView = useOptionalResource(
    storeCatalogResource,
    entry.prompt.kind === "app_install" && entryOrigin ? (entryOrigin as KernelId) : null,
    undefined,
  )
  const kernelsView = useOptionalResource(kernelsResource, null, undefined)
  useEffect(() => { void entry.loadContext?.() }, [key])
  useEffect(() => {
    if (!needsVoiceCapabilities || !entryOrigin || !hub?.withKernelLink) return
    let active = true
    setVoiceProvidersByKey(previous => ({ ...previous, [key]: { status: "loading", providers: [] } }))
    void hub.withKernelLink(entryOrigin as KernelId, queryKernelVoiceProviders).then(providers => {
      if (!active) return
      setVoiceProvidersByKey(previous => ({ ...previous, [key]: { status: "ready", providers } }))
    }, () => {
      if (!active) return
      setVoiceProvidersByKey(previous => ({ ...previous, [key]: { status: "ready", providers: [] } }))
    })
    return () => { active = false }
  }, [key, needsVoiceCapabilities, entryOrigin, hub])
  const index = open.indexOf(entry)
  const prompt = entry.prompt
  const hide = onHide
  const setShown = onShown
  const setSettled = onSettled
  const voiceCapabilities = prompt.kind === "app_install" && prompt.appInstall && prompt.appInstall.operation !== "update"
    ? appInstallVoiceCapabilities(prompt.appInstall)
    : []
  const voiceLoad = voiceProvidersByKey[entry.key]
  const voiceLoading = voiceCapabilities.length > 0 && (voiceLoad?.status ?? (hub?.withKernelLink && entry.origin ? "loading" : "ready")) === "loading"
  const matchingVoiceProviders = prompt.kind === "app_install" && prompt.appInstall && voiceCapabilities.length > 0 && !voiceLoading
    ? filterVoiceProvidersForApp(prompt.appInstall, voiceLoad?.providers ?? [])
    : []
  const selectedVoiceProvider = matchingVoiceProviders.some(provider => provider.id === selectedVoiceByKey[entry.key])
    ? selectedVoiceByKey[entry.key]!
    : matchingVoiceProviders[0]?.id ?? ""
  const voiceSetupBlocked = voiceCapabilities.length > 0 && (voiceLoading || matchingVoiceProviders.length === 0 || !selectedVoiceProvider)
  const answer = async (choiceId: string, proof?: InteractionPasskeyProof | InteractionSecretAnswer) => {
    if (answering.current || entry.key === settled) return
    if (choiceId === prompt.approveChoiceId && voiceSetupBlocked) return
    answering.current = true; setPending(true); setError(null)
    try {
      await entry.answer(choiceId, proof)
      setSettled(entry.key)
      // The install goes on after the owner approves; if it then fails to start, the owner is told why, and the voice provider is bound once it is installed.
      if (entry.prompt.kind === "app_install" && choiceId === entry.prompt.approveChoiceId && entry.origin) {
        const providerId = selectedVoiceProvider
        hub?.followInstall(
          entry.origin as KernelId,
          entry.prompt,
          providerId ? (link, installationId) => bindInstalledAppVoiceProvider(link, installationId, providerId) : undefined,
          installDisplayName || undefined,
        )
      }
    } catch (failure) { setError({ key: entry.key, text: refusalText(failure) }) } finally { answering.current = false; setPending(false) }
  }
  const formId = `passkey-form-${entry.key.replace(/[^\w-]/g, "_")}`
  const shownError = error?.key === entry.key ? error.text : null
  const sudo = (prompt.kind === "sudo" || prompt.sudo_request)
    ? sudoCardContent({ title: prompt.title, message: prompt.message, sudoRequest: prompt.sudo_request, sessionAlias: prompt.sessionAlias })
    : null
  const sudoLabels = sudo ? [sudo.room, entry.origin ? machineName?.(entry.origin) : undefined].filter((value): value is string => Boolean(value)) : []
  const targetMachine = entry.origin ? machineName?.(entry.origin)?.trim() || undefined : undefined
  const resolved = prompt.kernelScopedAccess
    ? resolveAccessCardCopy(prompt.title, prompt.message, targetMachine)
    : { title: prompt.title, message: prompt.message }
  const title = sudo ? sudo.title : (resolved.title || "Critical approval")
  const requesterInfo = prompt.requester ? splitAccessRequester(prompt.requester) : null
  // An App install or Vault value prompt has no Room stripe to reopen it: closing a Vault prompt cancels it on the kernel.
  const baseInstall = prompt.kind === "app_install" && prompt.appInstall ? appInstallSummary(prompt.appInstall) : null
  const install = baseInstall && prompt.appInstall ? { ...baseInstall, access: appInstallVoiceAccess(prompt.appInstall, baseInstall.access) } : null
  const secret = prompt.kind === "vault_secret"
  const cancelSecret = () => {
    if (pending || !entry.confirmed) return
    ;(document.getElementById(formId) as HTMLFormElement | null)?.reset()
    void answer(prompt.refuseChoiceId)
  }
  const installAppId = prompt.appInstall && typeof prompt.appInstall.review["appId"] === "string" ? prompt.appInstall.review["appId"] : null
  const storeMatch = installAppId && storeCatalogView.state === "data"
    ? storeCatalogView.data.apps.find(candidate => candidate.appId === installAppId) ?? null
    : null
  const installDisplayName = prompt.appInstall ? appInstallDisplayName(prompt.appInstall.review, storeMatch?.displayName) : ""
  const installHeadingTemplate = prompt.appInstall?.operation === "update"
    ? runtimeCardCopy.app_install.update_heading
    : prompt.appInstall?.operation === "reinstall"
      ? runtimeCardCopy.app_install.reinstall_heading
      : runtimeCardCopy.app_install.install_heading
  const installHeading = fillCardCopy(installHeadingTemplate, { name: installDisplayName })
  const installIconUrl = storeMatch?.iconDataUrl ?? null
  const installMachineName = targetMachine ?? (entryOrigin && kernelsView.state === "data"
    ? kernelsView.data.find(candidate => candidate.kernelId === entryOrigin)?.displayName ?? null
    : null)
  const installMachineSubtitle = installMachineName
    ? fillCardCopy(runtimeCardCopy.app_install.machine_subtitle, { machine: installMachineName })
    : null
  return (
    <Overlay key={entry.key} label={title} className={install ? "app-popup passkey-popup short-sheet" : "app-popup passkey-popup"} layer="app-popup-layer passkey-popup-layer" dismissible={entry.inInbox !== undefined || (!install && !secret)} onClose={install && !entry.inInbox ? () => undefined : secret ? cancelSecret : hide}>
      <div data-passkey-prompt={prompt.interactionId}>
        <div className="app-popup-body">
          {install ? <>
            <div className="app-install-hero">
              {installIconUrl ? (
                <span className="app-install-icon" data-app-install-icon>
                  <AppIconArtwork src={installIconUrl} />
                </span>
              ) : null}
              <div className="app-install-title-group">
                <h3 className="app-install-heading" data-app-install-heading>{installHeading}</h3>
                {installMachineSubtitle ? <small className="app-install-machine" data-app-install-machine>{installMachineSubtitle}</small> : null}
              </div>
            </div>
            <p className="passkey-popup-meta">{install.detail}</p>
            <ul className="passkey-popup-meta" data-app-install-access>{install.access.map(line => <li key={line}>{line}</li>)}</ul>
            {install.data ? <p className="passkey-popup-meta" data-app-install-data>{install.data}</p> : null}
            {voiceCapabilities.length > 0 ? (
              <div data-app-install-voice>
                {voiceLoading ? (
                  <p className="passkey-popup-meta" role="status">Checking configured voice providers…</p>
                ) : matchingVoiceProviders.length > 0 ? (
                  <label className="work-editor-field">
                    <span>Voice provider</span>
                    <SelectField
                      disabled={pending}
                      value={selectedVoiceProvider}
                      data-app-install-voice-provider
                      onChange={event => {
                        const chosen = event.currentTarget.value
                        setSelectedVoiceByKey(previous => ({ ...previous, [entry.key]: chosen }))
                      }}
                    >
                      {matchingVoiceProviders.map(provider => <option key={provider.id} value={provider.id}>{provider.displayName}</option>)}
                    </SelectField>
                  </label>
                ) : <p className="passkey-popup-meta" role="alert" data-app-install-voice-missing>No configured voice provider on this machine supports the required capability.</p>}
              </div>
            ) : null}
          </> : sudo ? <>
            {prompt.approvalUnavailable ? <p role="alert">{prompt.approvalUnavailable}</p> : null}
            <p className="sudo-card-title" data-sudo-title>{sudo.title}</p>
            {sudoLabels.length > 0 ? <div className="sudo-card-labels" data-sudo-labels>{sudoLabels.map(value => <small key={value} className="sudo-card-label">{value}</small>)}</div> : null}
            {sudo.request ? <p className="interaction-message" data-sudo-request>{sudo.request}</p> : null}
            <p className="passkey-popup-meta" role="timer" data-passkey-popup-countdown>{approvalCountdown(entry.remainingMs)}</p>
            {sudo.policy || sudo.fullTask ? (
              <details className="sudo-card-details" data-sudo-details>
                <summary>Details</summary>
                {sudo.policy ? <p className="passkey-popup-meta" data-sudo-policy>{sudo.policy}</p> : null}
                {sudo.fullTask ? <><p className="passkey-popup-meta">Requested task</p><pre className="interaction-message">{sudo.fullTask}</pre></> : null}
              </details>
            ) : null}
          </> : <>
            {prompt.approvalUnavailable ? <p role="alert">{prompt.approvalUnavailable}</p> : null}
            {targetMachine ? <p className="passkey-popup-meta" data-passkey-target-machine><strong>{runtimeCardCopy.kernel_access_grant.target_machine_label}:</strong> {targetMachine}</p> : null}
            <p className="interaction-message">{resolved.message}</p>
            <p className="passkey-popup-meta" role="timer" data-passkey-popup-countdown>{approvalCountdown(entry.remainingMs)}</p>
            {requesterInfo ? <div className="passkey-popup-requester" data-passkey-requester>
              {targetMachine && prompt.kernelScopedAccess ? <p className="passkey-popup-meta">{runtimeCardCopy.kernel_access_grant.origin_machine_label}: {targetMachine}</p> : null}
              <p className="passkey-popup-meta">{requesterInfo.summary}</p>
              {requesterInfo.details.length > 0 ? <details className="passkey-popup-details" data-passkey-requester-details>
                <summary>{runtimeCardCopy.kernel_access_grant.details_label}</summary>
                {requesterInfo.details.map(line => <p key={line} className="passkey-popup-meta">{line}</p>)}
              </details> : null}
            </div> : prompt.kernelScopedAccess ? null : <p className="passkey-popup-meta">Agent: {prompt.agentLabel ?? "See the request above"} · Room: {prompt.sessionAlias ?? prompt.sessionId}</p>}
          </>}
          <PasskeyForm key={entry.key} id={formId} entry={entry} pending={pending} onOverLimit={over => setOverLimit(over ? entry.key : null)} onMissing={() => setError({ key: entry.key, text: refusals.PASSKEY_REQUIRED! })} onAnswer={(choiceId, proof) => void answer(choiceId, proof)} />
          {shownError ? <p role="alert" data-passkey-popup-error>{shownError}</p> : <p role="status" className="passkey-popup-meta" data-passkey-popup-status>{pending ? "Sending approval…" : open.length > 1 ? `Request ${index + 1} of ${open.length}` : ""}</p>}
          <div className="dialog-actions">
            {open.length > 1 ? <ActionButton kind="secondary" className="dialog-actions-lead" disabled={pending} onClick={() => setShown(open[(index + 1) % open.length]!.key)}>Next</ActionButton> : null}
            <button type="button" className={prompt.kind === "vault_secret" || install ? "button-secondary" : "button-danger"} disabled={pending || !entry.confirmed} data-passkey-popup-refuse onClick={() => { (document.getElementById(formId) as HTMLFormElement | null)?.reset(); void answer(prompt.refuseChoiceId) }}>{prompt.kind === "vault_secret" || install ? "Cancel" : "Refuse"}</button>
            <ActionButton kind="inverted" type="submit" form={formId} disabled={pending || !entry.confirmed || Boolean(prompt.approvalUnavailable) || overLimit === entry.key || voiceSetupBlocked} data-passkey-popup-approve>{prompt.kind === "vault_secret" ? "Send" : install ? install.heading.split(" ")[0] : "Approve"}</ActionButton>
          </div>
        </div>
      </div>
    </Overlay>
  )
})

const PasskeyForm = memo(function PasskeyForm({ id, entry, pending, onOverLimit, onMissing, onAnswer }: { readonly id: string; readonly entry: PasskeyPopupEntry; readonly pending: boolean; readonly onOverLimit: (over: boolean) => void; readonly onMissing: () => void; readonly onAnswer: (choiceId: string, proof?: InteractionPasskeyProof | InteractionSecretAnswer) => void }) {
  const [remember, setRemember] = useState(0)
  const prompt = entry.prompt
  const access = prompt.kind === "access_grant" || prompt.kind === "access_extension"
  const sudo = prompt.kind === "sudo"
  const secret = prompt.kind === "vault_secret"
  // A card payment needs the typed passkey every time: nothing is remembered for it.
  const payment = isPaymentCardInteraction(prompt.interactionId)
  const window = sudo && (prompt.protocolVersion ?? 0) >= kernelSudoWindowFieldsMinimumProtocolVersion
  const duration = access || (window && prompt.lifetimeMinutes !== undefined)
  const { term } = prompt
  const startMinutes = term === "until_holder_exits" ? undefined : term?.minutes ?? prompt.lifetimeMinutes
  const [lifetime, setLifetime] = useState<AccessLifetime>(term === "until_holder_exits" ? UNTIL_AGENT_EXITS : startMinutes ?? 30)
  const max = prompt.maxLifetimeMinutes ?? startMinutes ?? 30
  const minutes = [...new Set(window ? [60, 120, 240, 480] : [startMinutes ?? 30, 5, 15, 30, 60, 120, max])].filter(term => term <= max).sort((a, b) => a - b)
  // Protocol 614 grants support until-exit access; extensions only add time.
  const terms: AccessLifetime[] = prompt.kind === "access_grant" && term !== undefined ? [...minutes, UNTIL_AGENT_EXITS] : minutes
  const input = useRef<HTMLInputElement>(null)
  // What was typed goes with the form; Send must not stay disabled for a field that is gone.
  useEffect(() => () => onOverLimit(false), [])
  // An App install is answered with a click, not a passkey.
  if (prompt.kind === "app_install") return <form id={id} className="passkey-popup-form" onSubmit={event => { event.preventDefault(); if (entry.confirmed) onAnswer(prompt.approveChoiceId) }} />
  return (
    <form id={id} className="passkey-popup-form" onSubmit={event => {
      event.preventDefault()
      // After a recoverable loss the kernel has not listed this prompt again: what was typed stays until it does.
      if (!entry.confirmed || prompt.approvalUnavailable) return
      const passkey = input.current?.value ?? ""
      if (secret && exceedsVaultSecretLimit(passkey)) return
      if (input.current) input.current.value = ""
      // A Vault value goes out as the answer itself and leaves the field at once.
      if (secret) { if (passkey) onAnswer(prompt.approveChoiceId, { secret: passkey }); return }
      // The owner may have remembered proof in another client; only the kernel decides whether an ordinary approval needs a fresh one.
      if (!passkey && (access || sudo || payment)) { onMissing(); return }
      onAnswer(prompt.approveChoiceId, passkey ? duration ? { passkey, accessLifetime: lifetime } : sudo || payment ? { passkey } : { passkey, rememberMinutes: remember || null } : undefined)
    }}>
      <label className="work-editor-field"><span>{secret ? "Secret" : "Chariox passkey"}</span><TextField ref={input} type="password" autoComplete="off" maxLength={secret ? undefined : 512} disabled={pending} data-autofocus data-passkey-popup-input onChange={secret ? event => onOverLimit(exceedsVaultSecretLimit(event.currentTarget.value)) : undefined} /></label>
      {secret ? null : duration ? <label className="work-editor-field"><span>{window ? "Sudo window" : "Access lifetime"}</span>
        <SelectField value={lifetime} disabled={pending} onChange={event => setLifetime(event.currentTarget.value === UNTIL_AGENT_EXITS ? UNTIL_AGENT_EXITS : Number(event.currentTarget.value))} data-passkey-popup-lifetime>
          {terms.map(term => <option key={term} value={term}>{term === UNTIL_AGENT_EXITS ? "Until the agent exits" : window ? `${term / 60} ${term === 60 ? "hour" : "hours"}` : `${term} minutes`}</option>)}
        </SelectField></label>
        : payment ? null
        : !sudo ? <label className="work-editor-field"><span>Remember for</span>
          <SelectField value={remember} disabled={pending} onChange={event => setRemember(Number(event.currentTarget.value))} data-passkey-popup-remember>
            <option value={0}>Off</option><option value={5}>5 minutes</option><option value={15}>15 minutes</option>
          </SelectField></label>
          : !window ? <p className="passkey-popup-meta">Authority ends when this turn yields or is revoked.</p> : null}
    </form>
  )
})
