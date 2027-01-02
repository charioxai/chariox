// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Apps: installed Chariox Apps (including background/headless Apps with their state and Uninstall)
// and the selected machine's browser restart & signed-in sites controls in one uniform row layout.
import { memo, useEffect, useRef, useState } from "react"
import { appDisplayName, isSystemAppId, kernelSupportsBrowserH264, kernelSupportsBrowserRestart, type AppInstallationRecord, type KernelBrowserH264, type KernelId, type Navigator, type OutlineKernel, type RoomApp } from "@chariox/terminal-domain"
import { kernelSupportsBrowserSignedInSites } from "@chariox/terminal-domain/settings-actions"
import { appInstallationsResource, builtinAppsMissingResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { AgentTextsSetting } from "./agent-texts-setting.js"
import { AppAgentRulesPopup, agentGroupsSummary } from "./app-agent-rules-popup.js"
import { useAppAgentPermissions } from "./data/use-app-agent-permissions.js"
import { newRightsSentence, waitsForOwner, type StoreInstallProgress } from "@chariox/terminal-domain/app-store"
import { formatAutoUpdateFailureSentence, useAppAutoUpdateFailures, type AppAutoUpdateFailure } from "./data/use-app-auto-update-failures.js"
import { useAppContractUpdate } from "./data/use-app-contract-update.js"
import { useResource } from "./data/use-resource.js"
import { DictationMenu } from "./dictation-menu.js"
import { InstalledAppIcon } from "./dock.js"
import { ActionControl } from "./action-control.js"
import { useSlowSetting } from "./choice-row.js"
import { Icon } from "./icon.js"
import { useSelectedMachine } from "./selected-machine.js"
import { useBrowserH264 } from "./data/use-browser-h264.js"
import { useBrowserRestart, type BrowserRestartMode, type BrowserRestartProgress } from "./data/use-browser-restart.js"
import { useBrowserSignedInSites, type BrowserSitesState } from "./data/use-browser-signed-in-sites.js"
import { useSettingsCommands } from "./ui-actions/settings-commands.js"
import type { UninstallAppTarget } from "./uninstall-app-confirm.js"
import "./press-styles.js"

export type UninstallAppRequest = UninstallAppTarget

function appStateLabel(app: AppInstallationRecord, system: boolean): string {
  if (!app.hasActiveRelease) return app.dataKept ? "Data kept" : "Inactive"
  if (app.needsUpdate) {
    const prefix = app.hasView === false ? "Background · " : ""
    return `${prefix}Needs an update`
  }
  if (system) return app.admissionPaused ? "System app · Paused" : "System app"
  const prefix = app.hasView === false ? "Background · " : ""
  return `${prefix}${app.admissionPaused ? "Paused" : "Running"}`
}

function browserStateLabel(
  state: BrowserRestartProgress | undefined,
  sitesStatus?: BrowserSitesState["status"],
  slow?: boolean,
): string {
  if (state === "starting") return "Starting…"
  if (state === "started") return "Started"
  if (state === "restarting") return "Restarting…"
  if (state === "restarted") return "Restarted"
  if (sitesStatus === "stopped") return "Stopped"
  if (sitesStatus === "loading") return slow ? "Loading…" : ""
  return "Running"
}

function browserAction(
  state: BrowserRestartProgress | undefined,
  sitesStatus?: BrowserSitesState["status"],
): { readonly label: "Start" | "Restart"; readonly ariaLabel: string; readonly mode: BrowserRestartMode; readonly busy: boolean } {
  if (state === "starting") return { label: "Start", ariaLabel: "Start the browser", mode: "start", busy: true }
  if (state === "restarting") return { label: "Restart", ariaLabel: "Restart the browser", mode: "restart", busy: true }
  if (state === undefined && sitesStatus === "stopped") return { label: "Start", ariaLabel: "Start the browser", mode: "start", busy: false }
  return { label: "Restart", ariaLabel: "Restart the browser", mode: "restart", busy: false }
}

const appAgentPermissionsCopy = {
  heading: "Can message your agents",
  always: "Always allowed",
  deny: "Denied",
  revoke: "Revoke",
} as const

/** Row 1473: the agents this App may (Always) or may not (Deny) message; empty or an older kernel shows nothing. */
function AppAgentPermissions({ navigator, kernel, installationId, name }: {
  readonly navigator: Navigator | undefined
  readonly kernel: OutlineKernel
  readonly installationId: string
  readonly name: string
}) {
  const { permissions, revoke } = useAppAgentPermissions(navigator, kernel.id, installationId)
  if (permissions.length === 0) return null
  return (
    <div className="settings-kernels" data-app-agent-permissions={installationId} aria-label={`${name}: ${appAgentPermissionsCopy.heading}`}>
      <h4 className="settings-window-section">{appAgentPermissionsCopy.heading}</h4>
      {permissions.map(permission => {
        const agent = permission.agentName || "Removed agent"
        return (
          <div key={permission.agentId} className="status-row settings-kernel settings-kernel-management-row settings-app-row" data-app-agent-permission={permission.agentId} data-decision={permission.decision}>
            <span className="settings-app-identity">
              <span className="settings-kernel-name">{agent}</span>
            </span>
            <small className="nav-row-count">{permission.decision === "always" ? appAgentPermissionsCopy.always : appAgentPermissionsCopy.deny}</small>
            <button type="button" className="button-secondary settings-app-action" data-action="revoke-app-agent-permission" aria-label={`${appAgentPermissionsCopy.revoke} ${name} for ${agent}`} onClick={() => { void revoke(permission.agentId) }}>{appAgentPermissionsCopy.revoke}</button>
          </div>
        )
      })}
    </div>
  )
}

const appRowName = (app: AppInstallationRecord) => app.name ?? appDisplayName(null, app.appId)

const InstalledAppRow = memo(function InstalledAppRow({ kernel, app, navigator, openApp, onUninstallApp, autoUpdateFailure, inFlightInstall, retryingAutoUpdate, onRetryAutoUpdate, onApproveAutoUpdate }: {
  readonly kernel: OutlineKernel
  readonly app: AppInstallationRecord
  readonly navigator?: Navigator
  readonly openApp?: (kernelId: KernelId, app: RoomApp) => void
  readonly onUninstallApp?: (app: UninstallAppRequest) => void
  readonly autoUpdateFailure?: AppAutoUpdateFailure
  readonly inFlightInstall?: StoreInstallProgress
  readonly retryingAutoUpdate?: boolean
  readonly onRetryAutoUpdate?: () => void
  readonly onApproveAutoUpdate?: () => void
}) {
  const [menuOpen, setMenuOpen] = useState(false)
  const [rulesOpen, setRulesOpen] = useState(false)
  const moreRef = useRef<HTMLButtonElement | null>(null)
  const name = appRowName(app)
  const system = isSystemAppId(app.appId)
  const needsUpdate = app.needsUpdate === true
  const state = appStateLabel(app, system)
  // What follows a plus names the build; a person needs only the version.
  const subtitle = app.version ? `v${app.version.split("+", 1)[0]}` : null
  const canUpdate = Boolean(navigator && app.hasActiveRelease && needsUpdate && app.channel !== "dev")
  const appUpdate = useAppContractUpdate({
    active: canUpdate,
    developer: app.channel === "dev",
    navigator,
    kernelId: kernel.id,
    installationId: app.installationId,
    appId: app.appId,
    title: name,
    knownInFlight: inFlightInstall,
  })
  const updating = appUpdate.state.kind === "updating"
  const updateError = appUpdate.state.kind === "failed" || appUpdate.state.kind === "no-fitting-version"
    ? appUpdate.state.message
    : null
  const canOpen = Boolean(openApp && app.hasView !== false && app.hasActiveRelease && !app.admissionPaused && !needsUpdate)
  const canUninstall = Boolean(onUninstallApp && !system && (app.hasActiveRelease || app.dataKept))
  const hasRules = Boolean(navigator && app.hasActiveRelease && !needsUpdate && app.agentGroups.length > 0)
  const triggerUninstall = () => {
    setMenuOpen(false)
    onUninstallApp?.({
      kernelId: kernel.id,
      kernelName: kernel.name,
      installationId: app.installationId,
      appId: app.appId,
      name,
      ...(app.channel ? { channel: app.channel } : {}),
      ...(app.generation ? { generation: app.generation } : {}),
    })
  }
  const showAutoUpdateFailure = Boolean(
    !needsUpdate && app.hasActiveRelease && app.channel !== "dev" && autoUpdateFailure && onRetryAutoUpdate,
  )
  // "Try again" led to an update with new rights: they are named here, and Update here is the yes.
  const retryAsks = !needsUpdate && !showAutoUpdateFailure && app.hasActiveRelease && inFlightInstall && onApproveAutoUpdate
    && inFlightInstall.newRights.length > 0 && (waitsForOwner(inFlightInstall) || retryingAutoUpdate) ? inFlightInstall : null
  const hasUpdateNote = showAutoUpdateFailure || Boolean(retryAsks)
  const hasMoreMenu = Boolean((canOpen || canUpdate) && canUninstall)
  const mainContent = (<>
    <InstalledAppIcon icon={app.icon ?? null} compact />
    <span className="settings-app-identity">
      <span className="settings-kernel-name">{name}</span>
      {hasRules || subtitle ? <small className="settings-app-meta">{[hasRules ? agentGroupsSummary(app.agentGroups, app.appId) : "", subtitle].filter(Boolean).join(" · ")}</small> : null}
    </span>
    {hasRules && !app.admissionPaused && !needsUpdate ? null : <small className="nav-row-count" data-settings-app-state>{state}</small>}
    {hasRules || canUpdate || canOpen || canUninstall ? <span className="status-row-actions">
      {hasRules ? <button type="button" className="button-secondary settings-app-action" data-action="app-agent-rules" aria-haspopup="dialog" aria-label={`What agents may do in ${name}`} onClick={() => setRulesOpen(true)}>Agents</button> : null}
      {canUpdate ? <button type="button" className="button-secondary settings-app-action" data-action="update-installed-app" disabled={updating} aria-label={`Update ${name}`} onClick={appUpdate.startUpdate}>{updating ? "Updating…" : "Update"}</button> : null}
      {canOpen ? <button type="button" className="button-secondary settings-app-action" data-action="open-installed-app" aria-label={`Open ${name}`} onClick={() => openApp!(kernel.id, { installationId: app.installationId, name, ...(app.windowMode ? { windowMode: app.windowMode } : {}) })}>Open</button> : null}
      {hasMoreMenu ? <button ref={moreRef} type="button" className="button-secondary settings-app-action settings-app-more" data-action="app-row-menu" data-installation-id={app.installationId} aria-haspopup="menu" aria-expanded={menuOpen} aria-label={`More actions for ${name}`} onClick={() => setMenuOpen(open => !open)}><Icon name="more-vertical" /></button>
        : canUninstall ? <button type="button" className="button-danger settings-app-action" data-action="uninstall-app" data-installation-id={app.installationId} aria-label={`Uninstall ${name} from ${kernel.name}`} onClick={triggerUninstall}>Uninstall</button> : null}
      {menuOpen && moreRef.current ? (
        <DictationMenu trigger={moreRef.current} label={`${name} actions`} className="settings-app-uninstall-menu" below close={() => setMenuOpen(false)}>
          <button type="button" className="nav-row nav-row-primary danger" role="menuitem" data-action="uninstall-app" data-installation-id={app.installationId} aria-label={`Uninstall ${name} from ${kernel.name}`} onClick={triggerUninstall}><Icon name="trash" /><span>Uninstall</span></button>
        </DictationMenu>
      ) : null}
    </span> : null}
  </>)
  const contractNewRights = appUpdate.state.kind === "update-available" && appUpdate.state.newRights?.length
    ? appUpdate.state.newRights
    : inFlightInstall && waitsForOwner(inFlightInstall)
      ? inFlightInstall.newRights
      : []
  return (<>
    <div
      className={`status-row settings-kernel settings-kernel-management-row settings-app-row${hasUpdateNote ? " settings-app-row-with-failure" : ""}`}
      data-settings-installed-app={app.installationId}
      data-settings-app-id={app.appId}
      data-settings-kernel={kernel.id}
      data-has-view={String(app.hasView !== false)}
      data-app-state={state}
    >
      {showAutoUpdateFailure ? (
        <>
          <div className="settings-app-row-main">{mainContent}</div>
          <div className={`settings-app-auto-update-failure${hasMoreMenu ? " has-more-menu" : ""}`} data-settings-app-auto-update-failure={app.installationId}>
            <small className="settings-app-auto-update-note">{formatAutoUpdateFailureSentence(app.version)}</small>
            <button
              type="button"
              className="button-secondary settings-app-action"
              data-action="retry-app-auto-update"
              disabled={Boolean(retryingAutoUpdate)}
              aria-label={`Try updating ${name} again`}
              onClick={onRetryAutoUpdate}
            >
              {retryingAutoUpdate ? "Updating…" : "Try again"}
            </button>
          </div>
        </>
      ) : retryAsks ? (
        <>
          <div className="settings-app-row-main">{mainContent}</div>
          <div className={`settings-app-auto-update-failure${hasMoreMenu ? " has-more-menu" : ""}`} data-settings-app-update-asks={app.installationId}>
            <small className="settings-app-auto-update-note" data-new-rights={app.installationId}>{newRightsSentence(retryAsks.newRights)}</small>
            <button
              type="button"
              className="button-secondary settings-app-action"
              data-action="approve-app-auto-update"
              disabled={Boolean(retryingAutoUpdate)}
              aria-label={`Update ${name}`}
              onClick={onApproveAutoUpdate}
            >
              {retryingAutoUpdate ? "Updating…" : "Update"}
            </button>
          </div>
        </>
      ) : mainContent}
    </div>
    {canUpdate && contractNewRights.length > 0 && !updating ? <p className="settings-accounts-note" data-new-rights={app.installationId}>{newRightsSentence(contractNewRights)}</p> : null}
    {needsUpdate && updateError ? <p className="settings-accounts-note" data-settings-app-update-error={app.installationId}>{updateError}</p> : null}
    {app.hasActiveRelease ? <AppAgentPermissions navigator={navigator} kernel={kernel} installationId={app.installationId} name={name} /> : null}
    {rulesOpen && navigator && hasRules ? <AppAgentRulesPopup navigator={navigator} kernelId={kernel.id} app={app} name={name} onClose={() => setRulesOpen(false)} /> : null}
  </>)
})

const KernelInstalledApps = memo(function KernelInstalledApps({ kernel, navigator, openApp, onUninstallApp }: {
  readonly kernel: OutlineKernel
  readonly navigator?: Navigator
  readonly openApp?: (kernelId: KernelId, app: RoomApp) => void
  readonly onUninstallApp?: (app: UninstallAppRequest) => void
}) {
  // Read remembered installations synchronously so reopening Settings > Apps renders them on the first frame.
  const installations = useResource(appInstallationsResource, kernel.id, undefined)
  const missing = useResource(builtinAppsMissingResource, kernel.id, undefined)
  const refreshKey = installations.state === "data"
    ? installations.data.map(app => `${app.installationId}:${app.generation ?? ""}:${app.version ?? ""}`).join("|")
    : ""
  const hasAutoUpdateRows = installations.state === "data"
    && installations.data.some(app => app.hasActiveRelease && app.channel !== "dev")
  const autoUpdate = useAppAutoUpdateFailures(navigator, kernel.id, refreshKey, hasAutoUpdateRows)

  useEffect(() => {
    if (!navigator) return
    const stops = [
      navigator.watchKernelResource(kernel.id, appInstallationsResource, undefined, {}, () => {}),
      navigator.watchKernelResource(kernel.id, builtinAppsMissingResource, undefined, {}, () => {}),
    ]
    return () => { for (const stop of stops) stop() }
  }, [navigator, kernel.id])

  if (installations.state !== "data") return null
  const visible = installations.data.filter(app => app.hasActiveRelease || app.dataKept)
    .sort((left, right) => appRowName(left).localeCompare(appRowName(right)) || left.installationId.localeCompare(right.installationId))
  return (
    <>
      {visible.map(app => {
        const failure = autoUpdate.failures.get(app.appId)
        const inFlight = autoUpdate.inFlight.get(app.appId)
        return (
          <InstalledAppRow
            key={`${kernel.id}:${app.installationId}`}
            kernel={kernel}
            app={app}
            navigator={navigator}
            openApp={openApp}
            onUninstallApp={onUninstallApp}
            autoUpdateFailure={failure}
            inFlightInstall={inFlight}
            retryingAutoUpdate={autoUpdate.retrying.has(app.appId)}
            onRetryAutoUpdate={failure ? () => autoUpdate.retry(app.appId) : undefined}
            onApproveAutoUpdate={inFlight && autoUpdate.retried.has(app.appId) ? () => autoUpdate.approve(inFlight) : undefined}
          />
        )
      })}
      {missing.state === "data" && missing.data ? <p className="settings-accounts-note" data-builtin-apps-missing>{missing.data}</p> : null}
    </>
  )
})

/** Which video codec the machine's browser and screens may use. The kernel owns the choice, so every client shows the same one. */
const BrowserVideoSetting = memo(function BrowserVideoSetting({ kernel, service }: { readonly kernel: OutlineKernel; readonly service: KernelBrowserH264 }) {
  const { value, error, retry, run } = useBrowserH264(service, kernel.id)
  const pending = value === null && !error
  const slow = useSlowSetting(pending)
  return (
    <div data-settings-browser-video={kernel.id}>
      {error ? (
        <div className="status-row settings-kernel settings-kernel-management-row" role="alert" data-setting-error="browser-h264">
          <span className="settings-kernel-name">H.264 video</span>
          <small className="nav-row-count">Could not load H.264 video setting.</small>
          <button type="button" className="button-secondary settings-app-action" data-action="retry-browser-h264" onClick={retry}>Try again</button>
        </div>
      ) : (
        <div className="notification-exit-switch device-switch-row">
          <label>
            <span className="settings-kernel-name">H.264 video</span>
            {value === null
              ? <>
                {slow ? <small className="nav-row-count" data-setting-loading-text="browser-h264">Loading…</small> : null}
                <span className="device-switch" data-setting-pending="browser-h264" aria-hidden="true" style={{ visibility: "hidden" }} />
              </>
              : <input type="checkbox" className="device-switch" role="switch" data-setting="browser-h264" aria-label={`H.264 video on ${kernel.name}`} checked={value} onChange={event => { void run(event.currentTarget.checked).catch(() => {}) }} />}
          </label>
        </div>
      )}
      <p className="settings-accounts-note">OpenH264 Video Codec provided by Cisco Systems, Inc.</p>
      <p className="settings-accounts-note">Turning this off also stops hardware H.264, so video can use more of this machine’s processor.</p>
    </div>
  )
})

export const AppsSettings = memo(function AppsSettings({ kernels, host, navigator, openApp, onUninstallApp }: {
  readonly kernels: readonly OutlineKernel[]
  readonly host: RoomBrowserHost | undefined
  readonly navigator?: Navigator
  readonly openApp?: (kernelId: KernelId, app: RoomApp) => void
  readonly onUninstallApp?: (app: UninstallAppRequest) => void
}) {
  const { progress, restart, clear } = useBrowserRestart(host)
  const root = useRef<HTMLDivElement>(null)
  const prevSitesStatusRef = useRef<Map<KernelId, BrowserSitesState["status"]>>(new Map())
  const selected = useSelectedMachine().kernel
  const selectedKernels = kernels.filter(kernel => kernel.id === selected?.id && !kernel.shared)
  const allRestartable = host ? kernels.filter(kernel => !kernel.shared && kernelSupportsBrowserRestart(kernel)) : []
  const restartable = allRestartable.filter(kernel => kernel.id === selected?.id)
  const siteKernels = restartable.filter(kernelSupportsBrowserSignedInSites)
  const { byKernel, signingOut, holdReorder, refresh, signOut } = useBrowserSignedInSites(host, siteKernels.map(kernel => kernel.id), navigator)
  const anySitesLoading = siteKernels.some(kernel => {
    const sitesState = byKernel.get(kernel.id)
    return !sitesState || sitesState.status === "loading"
  })
  const sitesSlow = useSlowSetting(anySitesLoading)

  useEffect(() => {
    const previous = prevSitesStatusRef.current
    for (const [id, sitesState] of byKernel) {
      const prior = previous.get(id)
      const currentProgress = progress.get(id)
      // If the browser stops again after an earlier Start/Restart, drop the stale completion badge so the row reverts to Stopped / Start.
      if (prior !== "stopped" && sitesState.status === "stopped" && (currentProgress === "started" || currentProgress === "restarted")) {
        clear(id)
      }
      previous.set(id, sitesState.status)
    }
    for (const id of [...previous.keys()]) {
      if (!byKernel.has(id)) previous.delete(id)
    }
  }, [byKernel, progress, clear])

  const runBrowserAction = (target: OutlineKernel, mode: BrowserRestartMode) =>
    restart(target.id, mode).then(async () => {
      if (!kernelSupportsBrowserSignedInSites(target)) return
      const nextStatus = await refresh(target.id)
      if (nextStatus === "stopped") clear(target.id)
    })

  useSettingsCommands(root, envelope => {
    if (envelope.command.kind !== "restartBrowser") return
    const kernelId = envelope.command.kernelId
    const target = allRestartable.find(kernel => kernel.id === kernelId)
    if (!target || !host) return
    envelope.handled = true
    envelope.detail = { machine: target.name, restarted: true }
    const mode: BrowserRestartMode = byKernel.get(target.id)?.status === "stopped" ? "start" : "restart"
    envelope.pending = runBrowserAction(target, mode)
  })
  return (
    <div ref={root} className="settings-window" data-settings-apps>
      <h3 className="settings-window-section">Apps</h3>
      <div className="settings-kernels" data-settings-installed-apps aria-label="Apps on your machines">
        {selectedKernels.map(kernel => (
          <KernelInstalledApps key={`apps:${kernel.id}`} kernel={kernel} navigator={navigator} openApp={openApp} onUninstallApp={onUninstallApp} />
        ))}
        {restartable.length === 0
          ? <small className="nav-row-count" data-empty-apps>This machine cannot restart its browser.</small>
          : restartable.map(kernel => {
            const state = progress.get(kernel.id)
            const supportsSites = kernelSupportsBrowserSignedInSites(kernel)
            const sitesState = supportsSites ? byKernel.get(kernel.id) : undefined
            const sitesStatus = supportsSites && host ? (sitesState?.status ?? "loading") : sitesState?.status
            const action = browserAction(state, sitesStatus)
            return (
              <div key={`browser:${kernel.id}`}>
                <div className="status-row settings-kernel settings-kernel-management-row settings-app-row" data-settings-app="browser" data-settings-kernel={kernel.id} data-restart={state ?? "idle"}>
                  <span className="desktop-icon-bubble desktop-app-icon settings-app-icon"><Icon name="browser" /></span>
                  <span className="settings-app-identity">
                    <span className="settings-kernel-name">Browser</span>
                  </span>
                  <small className="nav-row-count" data-settings-app-state data-deferred-loading={state === undefined && sitesStatus === "loading" ? "true" : undefined}>{browserStateLabel(state, sitesStatus, sitesSlow)}</small>
                  <ActionControl action="settings.restart_browser"><button type="button" className="button-secondary settings-app-action" data-action="restart-browser" disabled={action.busy} aria-label={action.ariaLabel} onClick={() => { void runBrowserAction(kernel, action.mode).catch(() => {}) }}>{action.label}</button></ActionControl>
                </div>
                {supportsSites ? (
                  <div
                    className="settings-kernels"
                    data-settings-browser-sites={kernel.id}
                    aria-label="Signed-in sites"
                    onPointerDown={() => holdReorder(true)}
                    onPointerUp={() => holdReorder(false)}
                    onPointerCancel={() => holdReorder(false)}
                  >
                    {sitesState?.stale && (sitesState.status === "ready" || sitesState.status === "stopped") ? (
                      <small className="nav-row-count" role="status" data-signed-in-sites-stale="true">Offline — showing last known signed-in sites.</small>
                    ) : null}
                    {!sitesState || sitesState.status === "loading" ? <small className="nav-row-count" data-signed-in-sites-loading data-deferred-loading="true" aria-hidden={!sitesSlow}>{sitesSlow ? "Loading…" : "\u00a0"}</small>
                      : sitesState.status === "stopped" ? <small className="nav-row-count" data-signed-in-sites-stopped>Start the browser to view signed-in sites.</small>
                      : sitesState.status === "error" ? (
                        <div className="status-row settings-kernel settings-kernel-management-row">
                          <small className="nav-row-count" data-signed-in-sites-error>Could not load signed-in sites.</small>
                          <ActionControl action="settings.restart_browser"><button type="button" className="button-secondary settings-app-action" data-action="refresh-signed-in-sites" onClick={() => { void refresh(kernel.id) }}>Retry</button></ActionControl>
                        </div>
                      ) : sitesState.sites.length === 0 ? <small className="nav-row-count" data-signed-in-sites-empty>No signed-in sites.</small>
                      : sitesState.sites.map(entry => {
                        const busy = signingOut.has(`${kernel.id}:${entry.site}`)
                        return (
                          <div key={entry.site} className="status-row settings-kernel settings-kernel-management-row" data-signed-in-site={entry.site}>
                            <span className="settings-kernel-name">{entry.site}</span>
                            <ActionControl action="settings.restart_browser"><button type="button" className="button-secondary settings-app-action" data-action="sign-out-site" disabled={busy} aria-label={`Sign out of ${entry.site}`} onClick={() => { void signOut(kernel.id, entry.site) }}>{busy ? "Signing out…" : "Sign out"}</button></ActionControl>
                          </div>
                        )
                      })}
                  </div>
                ) : null}
              </div>
            )
          })}
        {navigator ? selectedKernels.filter(kernelSupportsBrowserH264).map(kernel => <BrowserVideoSetting key={`video:${kernel.id}`} kernel={kernel} service={navigator.browserH264} />) : null}
      </div>
      {navigator ? selectedKernels.map(kernel => <AgentTextsSetting key={`texts:${kernel.id}`} navigator={navigator} kernelId={kernel.id} />) : null}
    </div>
  )
})
