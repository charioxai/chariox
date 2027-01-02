// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ShellLink } from "./shell-link.js"
import { useCompact } from "./use-compact.js"
// Settings → Accounts: a kernel's provider accounts grouped by provider, with each one's sign-in state and Default.
// The kernel owns the accounts; the domain's account model keeps one list per kernel, so the last list shows at once
// when the section reopens or the kernel changes and the kernel's answer replaces it in place.
import { memo, useEffect, useMemo, useRef, useState, type FormEvent } from "react"
import { AccountMenu } from "./lazy-surfaces.js"
import { reportBackgroundReadError, reportUiError } from "./ui-error.js"

import {
  kernelEntrySupportsUsageAlert,
  type AccountUsageFreshness, type AccountUsageSummary, type KernelId, type Navigator, type OutlineKernel, type PendingProviderAccountRemovalView, type ProviderAccountCopyOffer, type ProviderAccountIdentity, type ProviderAccountsRegistry, type ProviderAccountView, type ProviderLoginStart, type ProviderLoginState, type UsageAlertRule, type UsageAlertUnit, type VaultEntry,
  providerFamilyName,
} from "@chariox/terminal-domain"
import {
  copyWording, providerLoginMenuText, providerLoginVaultEntries, providerLoginVaultOrigin, providerAccountFailure, kernelSupportsProviderLoginMethod, providerAccountProviders, providerLoginMethodOptions, providerPreferredLoginMethod, ProviderLoginSession,
} from "@chariox/terminal-domain/provider-accounts"
import { accountTopAgentsView, accountUsageReadingView } from "@chariox/terminal-domain/dist/usage-consumption-view.js"
import { ProviderAccountsModel } from "@chariox/terminal-domain/dist/provider-accounts/model.js"
import { ProviderAccountCopyModel } from "@chariox/terminal-domain/dist/provider-accounts/copy-model.js"

import { Icon } from "./icon.js"
import { outlineKernelIsConnected, outlineKernelIsConnecting, outlineKernelProtocol } from "./data/machine-tree-connectivity.js"
import { useHalfMinuteNow } from "./minute-tick.js"
import { Overlay } from "./overlay.js"
import { ProviderIcon } from "./provider-icon.js"
import type { AccountMenuChoice } from "./settings-account-menu.js"
import { ensureSettingsAccountsStyles } from "./settings-accounts-styles.js"
import { sendUsageAlert, usageAlertLabel } from "./data/use-usage-alert.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { useStore } from "./use-store.js"
import "./press-styles.js"


export type AccountsServices = {
  readonly registry: ProviderAccountsRegistry
  readonly openVault: (kernel: OutlineKernel) => void
  /** The shell's toast. */
  readonly notify: (message: string) => void
  /** Aggregated account usage & burn rate keyed by `${kernelId}:${provider}:${profile_id}` (row 534/536). */
  readonly usageSummaries?: Readonly<Record<string, AccountUsageSummary>>
  /** Freshness metadata (observation time, window duration, reset boundary, stale flag) per account key (row 1095). */
  readonly usageFreshness?: Readonly<Record<string, AccountUsageFreshness>>
  /** Active person-set account usage alert rules keyed by `${kernelId}:${provider}:${profile_id}` (row 537). */
  readonly usageAlerts?: Readonly<Record<string, UsageAlertRule>>
  /** Sets or clears a person-set account usage alert on the account's kernel (row 537). */
  readonly setUsageAlert?: (kernelId: KernelId, provider: string, profileId: string, unit: UsageAlertUnit, threshold: number | null) => Promise<void>
  readonly refreshUsageKernel?: (kernelId: KernelId) => void
  /** Refreshes the kernel's usage snapshot when its reading is from cache, has unknown age, or is stale (row 1095). */
  readonly refreshStaleUsageKernel?: (kernelId: KernelId) => void
  readonly navigator?: Navigator
  /** Keeps provider usage readings fresh while Settings → Accounts is open. */
  readonly setUsageViewerOpen?: (open: boolean) => void
}

const providerLabel = (provider: string) => providerFamilyName(provider)
const reason = (error: unknown) => providerAccountFailure(error)
const EXPIRED_LOGIN_PATTERN = /(?:^|[^a-z])(?:expired|time(?:d\s*out|\s*out))(?![a-z])/i
const DUPLICATE_ACCOUNT_PATTERN = /\balready (?:signed in|authenticated) as\b/i
const isDeviceLogin = (login: ProviderLoginStart, userCode: string | null) => Boolean(userCode) || /device/i.test(login.login_kind)
const isDuplicateAccountFailure = (state: ProviderLoginState) => state.phase === "failed" && DUPLICATE_ACCOUNT_PATTERN.test(state.error ?? state.message ?? "")
/** Only a device code expires; any other sign-in keeps the kernel's reason and names a timeout plainly. */
function loginFailureText(state: ProviderLoginState, device: boolean): string {
  if (device) {
    const details = [state.error, state.message, state.output].filter(Boolean).join("\n")
    if (EXPIRED_LOGIN_PATTERN.test(details)) return "This sign-in code expired. Start a new one to try again."
  }
  const stated = state.error ?? state.message
  if (stated && stated !== "Sign-in did not finish. Try again.") return stated
  return /\btimed out\b/i.test(state.output) ? "Sign-in timed out. Start a new one to try again." : stated ?? "Sign-in did not finish. Try again."
}

type Dialog =
  | { readonly kind: "add"; readonly provider: string }
  | { readonly kind: "remove"; readonly account: ProviderAccountIdentity }
  /** `begin` starts a sign-in; `initialLogin` carries one that Add account already started so Retry starts a fresh one. */
  | { readonly kind: "login"; readonly account: ProviderAccountIdentity; readonly method: string | null; readonly preferredMethod?: string | null; readonly askMethod: boolean; readonly initialLogin?: ProviderLoginStart; readonly begin: (method: string | null) => Promise<ProviderLoginStart> }

/** A kernel older than the sign-in method choice, or one that reports no protocol, is not sent one. */
const methodFor = (kernel: OutlineKernel, method: string | null) => kernelSupportsProviderLoginMethod(outlineKernelProtocol(kernel)) ? method : null
const providersFor = (_kernel: OutlineKernel) => providerAccountProviders()

ensureSettingsAccountsStyles()

export const Accounts = memo(function Accounts({ services, kernels, kernel }: { readonly services: AccountsServices; readonly kernels: readonly OutlineKernel[]; /** The selected machine (top-bar chip); null while there is none. */ readonly kernel: OutlineKernel | null }) {
  ensureSettingsAccountsStyles()
  const now = useHalfMinuteNow(Boolean(kernel))
  useEffect(() => {
    services.setUsageViewerOpen?.(true)
    return () => services.setUsageViewerOpen?.(false)
  }, [services.setUsageViewerOpen])
  return (
    <div className="settings-window settings-accounts" data-settings-accounts data-selected-machine={kernel?.id ?? ""}>
      <h3 className="settings-window-section">Accounts</h3>
      {kernel ? <KernelAccounts key={kernel.id} services={services} kernel={kernel} kernels={kernels} now={now} /> : <p className="settings-accounts-note">Add a machine in Settings &gt; Machines to manage its accounts.</p>}
    </div>
  )
})

const KernelAccounts = memo(function KernelAccounts({ services, kernel, kernels, now }: { readonly services: AccountsServices; readonly kernel: OutlineKernel; readonly kernels: readonly OutlineKernel[]; readonly now: number }) {
  useProviderRegistry()
  const phone = useCompact()
  const [copyList, setCopyList] = useState(false)
  const { notify } = services
  const connected = outlineKernelIsConnected(kernel)
  const connecting = outlineKernelIsConnecting(kernel)
  const model = services.registry.forKernel(kernel.id, ProviderAccountsModel)
  const state = useStore(model.state)
  const copies = services.registry.copiesForKernel(kernel.id, ProviderAccountCopyModel)
  const copyState = useStore(copies.state)
  const vaultEntries = useStore(services.registry.entriesForKernel(kernel.id).state).entries
  const [menu, setMenu] = useState<{ readonly account: ProviderAccountView; readonly trigger: HTMLElement } | null>(null)
  const [dialog, setDialog] = useState<Dialog | null>(null)
  const [undoNow, setUndoNow] = useState(() => Date.now())
  const [undoingId, setUndoingId] = useState<string | null>(null)
  useEffect(() => {
    if (state.pendingRemovals.length === 0) return
    setUndoNow(Date.now())
    const timer = setInterval(() => setUndoNow(Date.now()), 250)
    return () => clearInterval(timer)
  }, [state.pendingRemovals.length])
  const visibleRemovals = state.pendingRemovals.filter(entry => entry.displayUntilMs > undoNow || undoingId === entry.removalId)
  const undoRemoval = (entry: PendingProviderAccountRemovalView) => {
    if (undoingId === entry.removalId) return
    setUndoingId(entry.removalId)
    void model.undoRemove(entry.removalId)
      .catch(error => {
        reportUiError("accounts.undo-remove", error)
        notify(reason(error))
      })
      .finally(() => setUndoingId(current => (current === entry.removalId ? null : current)))
  }
  // The list comes from the kernel resource feed (remembered first, then every change the kernel pushes): nothing here reads it.
  const receivedList = useRef(false)
  if (state.phase === "ready") receivedList.current = true
  // Background discovery keeps the last list; only an explicit refresh reports a failure.
  useEffect(() => { if (connected) void copies.refresh().catch(error => reportBackgroundReadError("accounts.copy-offers", error)) }, [copies, connected])
  // Refresh this machine's usage when opened, selected, connected, or returned to focus if the reading is stale or unknown.
  useEffect(() => {
    if (!connected) return
    services.refreshStaleUsageKernel?.(kernel.id)
    const onVisible = () => { if (document.visibilityState === "visible") services.refreshStaleUsageKernel?.(kernel.id) }
    document.addEventListener("visibilitychange", onVisible)
    return () => document.removeEventListener("visibilitychange", onVisible)
  }, [connected, kernel.id, services.refreshStaleUsageKernel])

  const startCopy = async (offer: ProviderAccountCopyOffer) => {
    const outcome = await copies.copy(offer)
    if (outcome.kind === "failed") notify(outcome.message)
    if (outcome.kind === "source_locked") {
      const source = kernels.find(entry => entry.id === offer.source_kernel_id)
      if (source) { setCopyList(false); services.openVault(source) }
      else notify(`Unlock the Vault on ${offer.source_label} and try again.`)
    }
  }
  const copyTargets = kernels.filter(entry => entry.id !== kernel.id && outlineKernelIsConnected(entry))
  const copyAccountTo = async (account: ProviderAccountView, targetKernelId: string) => {
    const target = kernels.find(entry => entry.id === targetKernelId)
    if (!target) return
    const targetCopies = services.registry.copiesForKernel(target.id, ProviderAccountCopyModel)
    try {
      await targetCopies.refresh()
    } catch (error) {
      reportUiError("accounts.copy-to-kernel", error)
      notify(`Could not check available accounts on ${target.name}. Try again.`)
      return
    }
    const offered = () => targetCopies.state.get().offers.find(
      entry => entry.offer.source_kernel_id === kernel.id
        && entry.offer.provider === account.identity.provider
        && entry.offer.account_profile === account.identity.profile_id,
    )
    const match = offered()
    if (!match) {
      notify(`${account.identity.label} is not available to copy to ${target.name}.`)
      return
    }
    // A locked or new receiving Vault holds the copy until its owner opens it there; this window shows the source kernel.
    const stopWatching = targetCopies.state.subscribe(() => { if (offered()?.status === "waiting") { stopWatching(); services.openVault(target) } })
    const outcome = await targetCopies.copy(match.offer).finally(stopWatching)
    if (outcome.kind === "copied") notify(`Copied ${account.identity.label} to ${target.name}.`)
    else if (outcome.kind === "failed") notify(outcome.message)
    else if (outcome.kind === "source_locked") services.openVault(kernel)
    else if (outcome.kind === "busy") {
      // This login's copy to that kernel already started earlier in this window.
      const status = offered()?.status
      if (status === "waiting") services.openVault(target)
      else if (status === "copied") notify(`${account.identity.label} is already copied to ${target.name}.`)
      else if (status === "copying") notify(`${account.identity.label} is still being copied to ${target.name}.`)
    }
  }
  const loaded = receivedList.current || state.providers.length > 0 || state.phase === "ready"
  const waiting = (connected || connecting) && !loaded && state.phase !== "failed"
  const supportedProviders = providersFor(kernel)
  const extraProviders = [
    ...state.providers.map(group => group.provider),
    ...visibleRemovals.map(entry => entry.provider),
  ].filter((provider, index, list) => !supportedProviders.some(entry => entry.id === provider) && list.indexOf(provider) === index)
  const groups = [...supportedProviders.map(entry => entry.id as string), ...extraProviders]
  const choose = (account: ProviderAccountView, choice: AccountMenuChoice) => {
    setMenu(null)
    if (choice === "default") void model.choose(account.identity).catch(error => reportUiError("accounts.default", error))
    else if (choice === "remove") setDialog({ kind: "remove", account: account.identity })
    else setDialog({ kind: "login", account: account.identity, method: null, preferredMethod: account.preferredLoginMethod, askMethod: providerLoginMethodOptions(account.identity.provider, account.preferredLoginMethod).length > 1, begin: method => model.signIn(account.identity, methodFor(kernel, method)) })
  }
  const offers = <>
      <h3 className="settings-window-section">Copy login from another machine</h3>
      <button type="button" className="button-secondary settings-accounts-refresh" data-action="refresh-copy-logins" disabled={!connected} onClick={() => { void copies.refresh().catch(() => notify("Could not refresh available logins. Try again.")) }}>Refresh available logins</button>
      {copyState.offers.length === 0 ? <p className="settings-accounts-note">Connect another machine of your account with a signed-in provider to copy its login here.</p> : null}
      {copyState.offers.map(({ offer, status }) => (
        <button key={`${offer.source_kernel_id}:${offer.provider}:${offer.account_profile}`} type="button" className="nav-row" data-action={status === "waiting" ? "open-copy-vault" : "copy-login"} data-copy-offer={offer.account_profile} disabled={status === "copying" || status === "copied"} onClick={() => { if (status === "waiting") { setCopyList(false); services.openVault(kernel) } else void startCopy(offer) }}>
          <Icon name="vault" /><span>{status === "waiting" ? `Waiting for you to unlock the Vault on ${kernel.name}` : status === "copying" ? copyWording.copying : status === "copied" ? copyWording.copied(offer) : copyWording.offer(offer)}</span>
        </button>
      ))}
  </>
  return (
    <>
      {groups.map(provider => {
        const accounts = state.providers.find(group => group.provider === provider)?.accounts ?? []
        const pendingRemovals = visibleRemovals.filter(entry => entry.provider === provider)
        const supported = supportedProviders.some(entry => entry.id === provider)
        return (
          <section key={provider} className="settings-account-group" data-account-provider={provider}>
            <header className="settings-account-group-head">
              <h3 className="settings-window-section">{providerLabel(provider)}</h3>
              <button type="button" className="button-secondary button-compact settings-account-add" data-action="add-account" disabled={!connected || !supported} onClick={() => setDialog({ kind: "add", provider })}><Icon name="plus" /><span>Add account</span></button>
            </header>
            {waiting ? <div className="settings-account settings-account-placeholder" aria-hidden="true"><span className="settings-account-bar" /></div>
              : accounts.length === 0 && pendingRemovals.length === 0 && loaded ? <p className="settings-account-empty">No {providerLabel(provider)} accounts yet.</p> : null}
            {accounts.map(account => {
              const usageKey = `${kernel.id}:${account.identity.provider}:${account.identity.profile_id}`
              return <AccountRow key={account.key} account={account} connected={connected} summary={services.usageSummaries?.[usageKey]} freshness={services.usageFreshness?.[usageKey]} now={now} alert={services.usageAlerts?.[usageKey]} open={menu?.account.key === account.key} onSignIn={() => choose(account, "sign-in")} onMenu={trigger => setMenu(menu?.account.key === account.key ? null : { account, trigger })} />
            })}
            {pendingRemovals.map(entry => (
              <PendingAccountRemovalRow
                key={entry.removalId}
                entry={entry}
                now={undoNow}
                busy={undoingId === entry.removalId}
                onUndo={() => undoRemoval(entry)}
              />
            ))}
          </section>
        )
      })}
      {phone ? <><button type="button" className="nav-row settings-phone-action" data-action="phone-copy-logins" onClick={event => {event.currentTarget.focus(); setCopyList(true)}}><span>Copy login from another machine</span><Icon name="chevron" /></button>
        {copyList && <Overlay label={`Copy login to ${kernel.name}`} className="phone-service-section settings-window" onClose={() => setCopyList(false)}>{offers}</Overlay>}</> : offers}
      <p className="settings-accounts-note">The default account is used for new agents. Running agents keep their account.</p>
      {menu ? (() => {
        const usageKey = `${kernel.id}:${menu.account.identity.provider}:${menu.account.identity.profile_id}`
        const summary = services.usageSummaries?.[usageKey]
        const alert = services.usageAlerts?.[usageKey]
        const alertUnit: UsageAlertUnit = summary?.unit_kind === "credit" ? "spend_usd" : "window_percent"
        const supportsAlert = kernelEntrySupportsUsageAlert(kernel)
        const saveAccountAlert = !supportsAlert
          ? undefined
          : services.setUsageAlert
            ? (unit: UsageAlertUnit, threshold: number | null) => services.setUsageAlert!(kernel.id, menu.account.identity.provider, menu.account.identity.profile_id, unit, threshold)
            : services.navigator
              ? async (unit: UsageAlertUnit, threshold: number | null) => {
                  await sendUsageAlert(services.navigator!, kernel.id, { target: { kind: "account", provider: menu.account.identity.provider, profile_id: menu.account.identity.profile_id }, unit, threshold })
                  services.refreshUsageKernel?.(kernel.id)
                }
              : undefined
        return <AccountMenu trigger={menu.trigger} name={menu.account.identity.label} chosen={menu.account.chosen} usable={menu.account.authState === "authenticated" || (menu.account.chosen && menu.account.authState === "unknown")} alert={alert} alertUnit={alertUnit} copyTargets={copyTargets} onChoose={choice => choose(menu.account, choice)} onCopyTo={targetId => { const account = menu.account; setMenu(null); void copyAccountTo(account, targetId) }} onClose={() => setMenu(null)}
          onSetAlert={saveAccountAlert}
          onRename={label => { const account = menu.account; setMenu(null); void model.rename(account.identity, label).catch(error => reportUiError("accounts.rename", error)) }} />
      })() : null}
      {dialog?.kind === "add" ? <AddDialog model={model} kernel={kernel} provider={dialog.provider} onClose={() => setDialog(null)} onStarted={(account, login, method) => {
        let current = account
        setDialog({
          kind: "login",
          account,
          method,
          preferredMethod: providerPreferredLoginMethod(model.state.get().providers, account.provider),
          askMethod: false,
          initialLogin: login,
          begin: next => {
            const stillListed = model.state.get().providers.some(group => group.provider === current.provider && group.accounts.some(entry => entry.identity.profile_id === current.profile_id))
            return stillListed
              ? model.signIn(current, methodFor(kernel, next))
              : model.add({ provider: current.provider, label: current.label, method: methodFor(kernel, next) })
                  .then(nextLogin => { current = { ...current, profile_id: nextLogin.account_profile }; return nextLogin })
          },
        })
      }} /> : null}
      {dialog?.kind === "remove" ? <RemoveDialog model={model} account={dialog.account} onClose={() => setDialog(null)} notify={notify} /> : null}
      {dialog?.kind === "login" ? <LoginDialog model={model} account={dialog.account} method={dialog.method} preferredMethod={dialog.preferredMethod ?? null} askMethod={dialog.askMethod} initialLogin={dialog.initialLogin} vaultEntries={vaultEntries} begin={dialog.begin} onClose={() => setDialog(null)} notify={notify} /> : null}
    </>
  )
})

function signInLine(account: ProviderAccountView): string {
  switch (account.authState) {
    case "authenticated": return ["Signed in", account.identitySummary?.trim(), account.plan?.trim()].filter(Boolean).join(" · ")
    case "expired": return "Sign-in expired"
    case "not_configured": return account.identity.provider === "opencode" ? "Not signed in · Free models available" : "Sign-in required"
    case "error": return "Sign-in failed"
    case "unknown": return "Sign-in not checked"
  }
}

const AccountRow = memo(function AccountRow({ account, connected, summary, freshness, now, alert, open, onSignIn, onMenu }: { readonly account: ProviderAccountView; readonly connected: boolean; readonly summary?: AccountUsageSummary; readonly freshness?: AccountUsageFreshness; readonly now: number; readonly alert?: UsageAlertRule; readonly open: boolean; readonly onSignIn: () => void; readonly onMenu: (trigger: HTMLElement) => void }) {
  const { label } = account.identity
  const usageReading = accountUsageReadingView(summary, freshness, now)
  const alertLine = usageAlertLabel(alert)
  const topAgents = accountTopAgentsView(summary)
  const needsSignIn = account.authState !== "authenticated"
  return (
    <div className="nav-row-action settings-account" data-settings-account={account.identity.profile_id} data-chosen={account.chosen}>
      <div className="settings-account-head">
        <div className="inner-list-row status-row settings-account-body">
          <ProviderIcon provider={account.identity.provider} />
          <div className="settings-account-main">
            <span className="settings-account-text">
              <strong data-owner-view-row>{label}</strong>
              <small>{signInLine(account)}</small>
              {usageReading ? (
                <small className="settings-account-usage" data-account-usage-summary data-usage-stale={usageReading.stale ? "true" : undefined} title={usageReading.title}>
                  {usageReading.summaryText}
                  {usageReading.ageText ? <span className="settings-account-usage-age" data-account-usage-age>{` · updated ${usageReading.ageText}`}</span> : null}
                  {usageReading.stale ? <>{" "}<span className="settings-account-usage-stale" data-account-usage-stale>Stale</span></> : null}
                </small>
              ) : null}
              {alertLine ? <small className="settings-account-usage" data-account-usage-alert>{alertLine}</small> : null}
            </span>
            {(account.chosen || account.managementUrl || needsSignIn) ? (
              <span className="settings-account-meta">
                {account.chosen ? <small className="settings-account-default">Default</small> : null}
                {account.managementUrl ? <ShellLink className="settings-account-management" href={account.managementUrl} target="_blank" rel="noopener noreferrer" title="Open OpenCode Console in your browser to manage usage">Manage usage</ShellLink> : null}
                {needsSignIn ? <button type="button" className="button-secondary button-compact settings-account-signin" data-action="account-sign-in" disabled={!connected} onClick={onSignIn}>Sign in</button> : null}
              </span>
            ) : null}
          </div>
        </div>
        <button type="button" className="nav-row-trailing-action" data-action="account-options" aria-haspopup="menu" aria-expanded={open} aria-label={`${label} options`} onClick={event => onMenu(event.currentTarget)}><Icon name="more-vertical" /></button>
      </div>
      {topAgents.length > 0 ? (
        <ul className="settings-account-top-agents" data-account-top-agents>
          {topAgents.map(entry => (
            <li key={entry.key} className="settings-account-top-agent" data-account-top-agent={entry.key}>
              <small className="settings-account-top-agent-name" title={entry.label}>{entry.label}</small>
              <small className="settings-account-top-agent-detail" title={entry.detail}>{entry.detail}</small>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  )
})

const PendingAccountRemovalRow = memo(function PendingAccountRemovalRow({ entry, now, busy, onUndo }: { readonly entry: PendingProviderAccountRemovalView; readonly now: number; readonly busy: boolean; readonly onUndo: () => void }) {
  const effectiveNow = Math.max(now, Date.now())
  const remainingMs = Math.min(entry.displayMs, Math.max(0, entry.displayUntilMs - effectiveNow))
  const secondsLeft = Math.max(1, Math.ceil(remainingMs / 1000))
  return (
    <div className="settings-account settings-account-removing" role="status" data-pending-account-removal={entry.removalId} data-removed-profile={entry.profileId}>
      <div className="inner-list-row status-row settings-account-body">
        <ProviderIcon provider={entry.provider} />
        <div className="settings-account-main">
          <span className="settings-account-text">
            <strong>{`Removed ${entry.label}`}</strong>
            <small>{`Deleting local sign-in in ${secondsLeft}s`}</small>
          </span>
          <span className="settings-account-meta">
            <button type="button" className="button-secondary button-compact settings-account-undo" data-action="undo-remove-account" aria-label={`Undo removing ${entry.label}`} disabled={busy} onClick={onUndo}>
              {busy ? "Undoing…" : "Undo"}
            </button>
          </span>
        </div>
      </div>
    </div>
  )
})

const AddDialog = memo(function AddDialog({ model, kernel, provider: initial, onClose, onStarted }: { readonly model: ProviderAccountsModel; readonly kernel: OutlineKernel; readonly provider: string; readonly onClose: () => void; readonly onStarted: (account: ProviderAccountIdentity, login: ProviderLoginStart, method: string) => void }) {
  const connected = outlineKernelIsConnected(kernel)
  const supportedProviders = providersFor(kernel)
  const [provider, setProvider] = useState(initial)
  const [label, setLabel] = useState("")
  const [method, setMethod] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const supported = supportedProviders.some(entry => entry.id === provider)
  const options = supported ? supportedProviders : [...supportedProviders, ...providerAccountProviders().filter(entry => entry.id === provider)]
  const accounts = useStore(model.state).providers
  const methods = providerLoginMethodOptions(provider, providerPreferredLoginMethod(accounts, provider))
  const chosen = methods.find(entry => entry.value === method) ?? methods[0]!
  const canSubmit = connected && supported && Boolean(label.trim()) && !busy
  const submit = (event: FormEvent) => {
    event.preventDefault()
    const name = label.trim()
    if (!canSubmit || !name) return
    setError(null)
    setBusy(true)
    model.add({ provider, label: name, method: methodFor(kernel, chosen.value) })
      .then(login => onStarted({ provider, profile_id: login.account_profile, label: name }, login, chosen.value))
      .catch(failure => { reportUiError("accounts.add", failure); setError(reason(failure)); setBusy(false) })
  }
  return (
    <Overlay label="Add account" className="app-popup settings-account-popup" layer="app-popup-layer" onClose={() => { if (!busy) onClose() }}>
      <form data-add-account className="app-popup-body" onSubmit={submit}>
        <div className="room-setup-list">
          <label className="room-setup-row"><span className="room-setup-label">Provider</span>
            <select className="ui-select" aria-label="Provider" disabled={busy} value={provider} onChange={event => { setProvider(event.target.value); setMethod(null); setError(null) }}>{options.map(entry => <option key={entry.id} value={entry.id}>{entry.label}</option>)}</select></label>
          <label className="room-setup-row"><span className="room-setup-label">Name</span>
            <input className="ui-input" aria-label="Name" data-autofocus required disabled={busy} maxLength={80} autoComplete="off" value={label} onChange={event => { setLabel(event.target.value); setError(null) }} /></label>
          <label className="room-setup-row"><span className="room-setup-label">Sign in with</span>
            {methods.length > 1
              ? <select className="ui-select" aria-label="Sign in with" disabled={busy} value={chosen.value} onChange={event => { setMethod(event.target.value); setError(null) }}>{methods.map(entry => <option key={entry.value} value={entry.value}>{entry.label}</option>)}</select>
              : <span className="settings-account-fixed">{chosen.label}</span>}</label>
        </div>
        {error ? <p className="settings-account-error" role="alert" data-add-account-error>{error}</p> : null}
        <footer className="dialog-actions">
          <button type="button" className="button-secondary" disabled={busy} onClick={onClose}>Cancel</button>
          <button type="submit" className="button-inverted" disabled={!canSubmit}>{busy ? "Adding…" : error ? "Try again" : "Add & sign in"}</button>
        </footer>
      </form>
    </Overlay>
  )
})

const RemoveDialog = memo(function RemoveDialog({ model, account, onClose, notify }: { readonly model: ProviderAccountsModel; readonly account: ProviderAccountIdentity; readonly onClose: () => void; readonly notify: (message: string) => void }) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const remove = () => {
    setError(null)
    setBusy(true)
    model.remove(account).then(pending => {
      if (!pending) notify(`Removed ${account.label}`)
      onClose()
    }).catch(failure => { reportUiError("accounts.remove", failure); setError(reason(failure)); setBusy(false) })
  }
  return (
    <Overlay label={`Remove ${account.label}`} className="app-popup settings-account-popup" layer="app-popup-layer" onClose={() => { if (!busy) onClose() }}>
      <div className="app-popup-body" data-remove-account>
        <p>Remove this {providerLabel(account.provider)} account from this machine?</p>
        <p className="settings-account-hint">Chariox removes this account from this machine and deletes its local sign-in and managed folder after a short Undo window. Linked folders and copies on other machines stay.</p>
        {error ? <p className="settings-account-error" role="alert" data-remove-account-error>{error}</p> : null}
        <footer className="dialog-actions">
          <button type="button" className="button-secondary" data-autofocus disabled={busy} onClick={onClose}>Cancel</button>
          <button type="button" className="button-danger settings-account-remove" data-solid="true" disabled={busy} onClick={remove}><Icon name="trash" /><span>Remove account</span></button>
        </footer>
      </div>
    </Overlay>
  )
})

const LoginDialog = memo(function LoginDialog({ model, account, method: initial, preferredMethod, askMethod, initialLogin, vaultEntries, begin, onClose, notify }: { readonly model: ProviderAccountsModel; readonly account: ProviderAccountIdentity; readonly method: string | null; readonly preferredMethod: string | null; readonly askMethod: boolean; readonly initialLogin?: ProviderLoginStart | undefined; readonly vaultEntries: readonly VaultEntry[]; readonly begin: (method: string | null) => Promise<ProviderLoginStart>; readonly onClose: () => void; readonly notify: (message: string) => void }) {
  const methods = providerLoginMethodOptions(account.provider, preferredMethod)
  const [method, setMethod] = useState(initial ?? methods[0]!.value)
  const [started, setStarted] = useState(!askMethod)
  const [attempt, setAttempt] = useState(0)
  const [session, setSession] = useState<ProviderLoginSession | null>(null)
  const [startError, setStartError] = useState<string | null>(null)
  const ended = useRef(false)
  const startInputs = useRef({ model, begin, method, initialLogin })
  startInputs.current = { model, begin, method, initialLogin }
  useEffect(() => {
    if (!started) return
    const { model: currentModel, begin: startLogin, method: chosenMethod, initialLogin: prestarted } = startInputs.current
    let live = true
    let following: ProviderLoginSession | null = null
    setSession(null)
    setStartError(null)
    const start = attempt === 0 && prestarted ? Promise.resolve(prestarted) : startLogin(chosenMethod)
    start.then(login => {
      // Closed before the kernel answered: the sign-in it started is ended, not left running.
      if (!live) { if (login.login_id) void currentModel.cancelLogin(login.login_id).catch(failure => reportUiError("accounts.cancel-login", failure)); return }
      following = new ProviderLoginSession(currentModel, login)
      setSession(following)
    }).catch(failure => {
      if (!live) return
      reportUiError("accounts.login", failure)
      setStartError(reason(failure))
    })
    return () => { live = false; if (following && !ended.current) void following.cancel().catch(failure => reportUiError("accounts.cancel-login", failure)); following?.close() }
    // One sign-in per attempt: it starts when the method is settled or Retry begins a fresh code.
  }, [started, attempt])
  const close = () => {
    if (ended.current) return
    ended.current = true
    if (session) void session.cancel().catch(failure => reportUiError("accounts.cancel-login", failure))
    onClose()
  }
  const retry = () => { if (!ended.current) setAttempt(current => current + 1) }
  const signedIn = () => { if (ended.current) return; ended.current = true; notify(`${account.label} is signed in`); onClose() }
  return (
    <Overlay label="Sign in" className="app-popup settings-account-popup" layer="app-popup-layer" onClose={close}>
      <div className="app-popup-body" data-account-login>
        {!started ? (
          <div className="room-setup-list"><label className="room-setup-row"><span className="room-setup-label">Sign in with</span>
            <select className="ui-select" aria-label="Sign in with" value={method} onChange={event => setMethod(event.target.value)}>{methods.map(entry => <option key={entry.value} value={entry.value}>{entry.label}</option>)}</select></label></div>
        ) : session ? <LoginBody key={attempt} session={session} entries={providerLoginVaultEntries(vaultEntries, providerLoginVaultOrigin(account.provider, method) ?? "")} onSignedIn={signedIn} />
          : startError ? <p role="alert">{startError}</p>
            : <LoginWaiting text="Starting sign-in…" />}
        <footer className="dialog-actions">
          {session ? <SessionActions session={session} provider={account.provider} onClose={close} onRetry={retry} />
            : startError ? <><button type="button" className="button-secondary" onClick={close}>Close</button><button type="button" className="button-inverted" data-autofocus data-action="retry-provider-sign-in" onClick={retry}>Retry</button></>
              : <button type="button" className="button-secondary" data-autofocus onClick={close}>Cancel</button>}
          {!started ? <button type="button" className="button-inverted" data-autofocus onClick={() => setStarted(true)}>Sign in</button> : null}
        </footer>
      </div>
    </Overlay>
  )
})

const SessionActions = memo(function SessionActions({ session, provider, onClose, onRetry }: { readonly session: ProviderLoginSession; readonly provider: string; readonly onClose: () => void; readonly onRetry: () => void }) {
  const state = useStore(session.state)
  const failed = state.phase === "failed"
  const retryLabel = isDuplicateAccountFailure(state)
    ? (provider === "antigravity" ? "Use a different Google account" : "Use a different account")
    : "Retry"
  return <>
    <button type="button" className="button-secondary" data-autofocus={!failed || undefined} onClick={onClose}>{state.phase === "running" ? "Cancel" : "Close"}</button>
    {failed ? <button type="button" className="button-inverted" data-autofocus data-action="retry-provider-sign-in" onClick={onRetry}>{retryLabel}</button> : null}
  </>
})

const LoginWaiting = memo(function LoginWaiting({ text, hint }: { readonly text: string; readonly hint?: string }) {
  return (
    <div className="settings-account-waiting" role="status" data-login-waiting>
      <span className="agent-dot working" aria-hidden="true" />
      <div className="settings-account-waiting-text">
        <p>{text}</p>
        {hint ? <small className="settings-account-hint">{hint}</small> : null}
      </div>
    </div>
  )
})

const LoginBody = memo(function LoginBody({ session, entries, onSignedIn }: { readonly session: ProviderLoginSession; readonly entries: readonly VaultEntry[]; readonly onSignedIn: () => void }) {
  const state = useStore(session.state)
  const [sending, setSending] = useState(false)
  const [input, setInput] = useState("")
  const [feedback, setFeedback] = useState<string | null>(null)
  const [entryId, setEntryId] = useState("")
  const selectedEntry = entries.find(entry => entry.id === entryId)
  useEffect(() => { if (!selectedEntry && entryId) setEntryId("") }, [selectedEntry, entryId])
  useEffect(() => { if (state.phase === "succeeded") onSignedIn() })
  useEffect(() => { if (state.phase === "failed") reportUiError("accounts.login", state.error ?? "Sign-in did not finish") }, [state.phase, state.error])
  const send = (event: FormEvent) => {
    event.preventDefault()
    setSending(true); setFeedback(null)
    session.sendInput(input).then(() => setInput("")).catch(() => undefined).finally(() => setSending(false))
  }
  const useEntry = (event: FormEvent) => {
    event.preventDefault()
    if (!selectedEntry) return
    setSending(true); setFeedback(null)
    session.useVaultEntry(selectedEntry.id).catch(() => undefined).finally(() => setSending(false))
  }
  const checking = sending || state.checking
  const device = isDeviceLogin(session.login, state.userCode)
  if (state.phase === "failed") return <p role="alert">{loginFailureText(state, device)}</p>
  if (state.phase === "cancelled") return <p role="status">{state.message ?? "Sign-in was cancelled."}</p>
  if (state.phase !== "running") return null
  return (
    <>
      {state.url ? <div className="settings-account-login-links">
        <ShellLink className="button-inverted" href={state.url} target="_blank" rel="noopener noreferrer" data-action="open-provider-sign-in"><Icon name="popout" /><span>Open provider sign-in</span></ShellLink>
        <button type="button" className="button-secondary" data-action="copy-provider-sign-in" onClick={() => {
          void (async () => { try { await navigator.clipboard.writeText(state.url!); setFeedback("Link copied.") } catch (error) { reportUiError("accounts.copy-link", error) } })()
        }}>Copy link</button>
      </div> : null}
      {feedback ? <p className="settings-account-hint" role="status">{feedback}</p> : null}
      {state.userCode ? <p>Enter this code there: <code>{state.userCode}</code></p> : null}
      {session.login.provider === "opencode" && providerLoginMenuText(state.output) ? <pre className="settings-account-output" aria-label="Sign-in choices">{providerLoginMenuText(state.output)}</pre> : null}
      {state.input ? <form className="settings-account-input" onSubmit={send}><input className="ui-input" type="password" autoComplete="off" aria-label={state.input.label ?? "Sign-in input"} placeholder={state.input.placeholder ?? undefined} disabled={checking} value={input} onChange={event => setInput(event.target.value)} /><button type="submit" className="button-inverted settings-account-send" disabled={checking} aria-busy={checking || undefined}>{checking ? <><span className="agent-dot working" aria-hidden="true" /><span>Checking…</span></> : "Send"}</button></form> : null}
      {state.input && entries.length > 0 ? <form className="settings-account-input" onSubmit={useEntry}>
        <select className="ui-select" aria-label="Use a Vault entry" value={selectedEntry?.id ?? ""} disabled={checking} onChange={event => setEntryId(event.target.value)}>
          <option value="">Use a Vault entry</option>{entries.map(entry => <option key={entry.id} value={entry.id}>{entry.name}</option>)}</select>
        <button type="submit" className="button-inverted settings-account-send" disabled={checking || !selectedEntry} aria-busy={checking || undefined}>{checking ? <><span className="agent-dot working" aria-hidden="true" /><span>Checking…</span></> : "Use"}</button></form> : null}
      {state.error ? <p role="alert">{state.error}</p> : null}
      {checking
        ? <LoginWaiting text="Checking sign-in…" />
        : !state.input
          ? <LoginWaiting text={state.message ?? (device ? "Waiting for sign-in to finish on the other device" : "Waiting for sign-in to finish")} hint="This closes by itself when you’re signed in." />
          : !state.error && (state.message || !feedback) ? <p role="status">{state.message ?? "Waiting for sign-in."}</p> : null}
    </>
  )
})
