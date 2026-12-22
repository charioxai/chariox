// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Apps: installed Chariox Apps (including background/headless Apps with their state and Uninstall)
// and the selected machine's browser restart & signed-in sites controls in one uniform row layout.
import { useEffect, useRef, useState } from "react"
import { appDisplayName, isSystemAppId, kernelSupportsBrowserH264, kernelSupportsBrowserRestart, kernelSupportsBrowserSignedInSites, type AppInstallationRecord, type KernelBrowserH264, type KernelId, type Navigator, type OutlineKernel, type RoomApp } from "@chariox/terminal-domain"
import { appInstallationsResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { useResource } from "./data/use-resource.js"
import { DictationMenu } from "./dictation-menu.js"
import { InstalledAppIcon } from "./dock.js"
import { Icon } from "./icon.js"
import { useSelectedMachine } from "./selected-machine.js"
import { useBrowserH264 } from "./data/use-browser-h264.js"
import { useBrowserRestart } from "./data/use-browser-restart.js"
import { useBrowserSignedInSites } from "./data/use-browser-signed-in-sites.js"
import type { UninstallAppTarget } from "./uninstall-app-confirm.js"

export type UninstallAppRequest = UninstallAppTarget

function appStateLabel(app: AppInstallationRecord, system: boolean): string {
  if (!app.hasActiveRelease) return app.dataKept ? "Data kept" : "Inactive"
  if (system) return app.admissionPaused ? "System app · Paused" : "System app"
  const prefix = app.hasView === false ? "Background · " : ""
  return `${prefix}${app.admissionPaused ? "Paused" : "Running"}`
}

function browserStateLabel(state: "restarting" | "restarted" | undefined): string {
  if (state === "restarting") return "Restarting…"
  if (state === "restarted") return "Restarted"
  return "Running"
}

function InstalledAppRow({ kernel, app, openApp, onUninstallApp }: {
  readonly kernel: OutlineKernel
  readonly app: AppInstallationRecord
  readonly openApp?: (kernelId: KernelId, app: RoomApp) => void
  readonly onUninstallApp?: (app: UninstallAppRequest) => void
}) {
  const [menuOpen, setMenuOpen] = useState(false)
  const moreRef = useRef<HTMLButtonElement | null>(null)
  const name = app.name ?? appDisplayName(null, app.appId)
  const system = isSystemAppId(app.appId)
  const state = appStateLabel(app, system)
  const subtitle = app.version ? `v${app.version}` : null
  const canOpen = Boolean(openApp && app.hasView !== false && app.hasActiveRelease && !app.admissionPaused)
  const canUninstall = Boolean(onUninstallApp && !system && (app.hasActiveRelease || app.dataKept))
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
  return (
    <div className="status-row settings-kernel settings-kernel-management-row settings-app-row" data-settings-installed-app={app.installationId} data-settings-app-id={app.appId} data-settings-kernel={kernel.id} data-has-view={String(app.hasView !== false)} data-app-state={state}>
      <InstalledAppIcon icon={app.icon ?? null} compact />
      <span className="settings-app-identity">
        <span className="settings-kernel-name">{name}</span>
        {subtitle ? <small className="settings-app-meta">{subtitle}</small> : null}
      </span>
      <small className="nav-row-count" data-settings-app-state>{state}</small>
      {canOpen && canUninstall ? (
        <span className="status-row-actions">
          <button type="button" className="button-secondary settings-app-action" data-action="open-installed-app" aria-label={`Open ${name}`} onClick={() => openApp!(kernel.id, { installationId: app.installationId, name, ...(app.windowMode ? { windowMode: app.windowMode } : {}) })}>Open</button>
          <button ref={moreRef} type="button" className="button-secondary settings-app-action settings-app-more" data-action="app-row-menu" data-installation-id={app.installationId} aria-haspopup="menu" aria-expanded={menuOpen} aria-label={`More actions for ${name}`} onClick={() => setMenuOpen(open => !open)}><Icon name="more-vertical" /></button>
          {menuOpen && moreRef.current ? (
            <DictationMenu trigger={moreRef.current} label={`${name} actions`} below close={() => setMenuOpen(false)}>
              <button type="button" className="nav-row nav-row-primary danger" role="menuitem" data-action="uninstall-app" data-installation-id={app.installationId} aria-label={`Uninstall ${name} from ${kernel.name}`} onClick={triggerUninstall}><Icon name="trash" /><span>Uninstall</span></button>
            </DictationMenu>
          ) : null}
        </span>
      ) : canOpen ? (
        <button type="button" className="button-secondary settings-app-action" data-action="open-installed-app" aria-label={`Open ${name}`} onClick={() => openApp!(kernel.id, { installationId: app.installationId, name, ...(app.windowMode ? { windowMode: app.windowMode } : {}) })}>Open</button>
      ) : canUninstall ? (
        <button type="button" className="button-danger settings-app-action" data-action="uninstall-app" data-installation-id={app.installationId} aria-label={`Uninstall ${name} from ${kernel.name}`} onClick={triggerUninstall}>Uninstall</button>
      ) : null}
    </div>
  )
}

function KernelInstalledApps({ kernel, navigator, openApp, onUninstallApp }: {
  readonly kernel: OutlineKernel
  readonly navigator?: Navigator
  readonly openApp?: (kernelId: KernelId, app: RoomApp) => void
  readonly onUninstallApp?: (app: UninstallAppRequest) => void
}) {
  // Read remembered installations synchronously so reopening Settings > Apps renders them on the first frame.
  const installations = useResource(appInstallationsResource, kernel.id, undefined)

  useEffect(() => {
    if (!navigator) return
    return navigator.watchKernelResource(kernel.id, appInstallationsResource, undefined, {}, () => {})
  }, [navigator, kernel.id])

  if (installations.state !== "data") return null
  const visible = installations.data.filter(app => app.hasActiveRelease || app.dataKept)
  return (
    <>
      {visible.map(app => (
        <InstalledAppRow key={`${kernel.id}:${app.installationId}`} kernel={kernel} app={app} openApp={openApp} onUninstallApp={onUninstallApp} />
      ))}
    </>
  )
}

/** Which video codec the machine's browser and screens may use. The kernel owns the choice, so every client shows the same one. */
function BrowserVideoSetting({ kernel, service }: { readonly kernel: OutlineKernel; readonly service: KernelBrowserH264 }) {
  const { value, run } = useBrowserH264(service, kernel.id)
  return (
    <div data-settings-browser-video={kernel.id}>
      <div className="notification-exit-switch device-switch-row">
        <label>
          <span className="settings-kernel-name">H.264 video</span>
          <input type="checkbox" className="device-switch" role="switch" data-setting="browser-h264" aria-label={`H.264 video on ${kernel.name}`} checked={value ?? false} disabled={value === null} onChange={event => { void run(event.currentTarget.checked).catch(() => {}) }} />
        </label>
      </div>
      <p className="settings-accounts-note">OpenH264 Video Codec provided by Cisco Systems, Inc.</p>
      <p className="settings-accounts-note">Turning this off also stops hardware H.264, so video can use more of this machine’s processor.</p>
    </div>
  )
}

export function AppsSettings({ kernels, host, navigator, openApp, onUninstallApp }: {
  readonly kernels: readonly OutlineKernel[]
  readonly host: RoomBrowserHost | undefined
  readonly navigator?: Navigator
  readonly openApp?: (kernelId: KernelId, app: RoomApp) => void
  readonly onUninstallApp?: (app: UninstallAppRequest) => void
}) {
  const { progress, restart } = useBrowserRestart(host)
  const selected = useSelectedMachine().kernel
  const selectedKernels = kernels.filter(kernel => kernel.id === selected?.id && !kernel.shared)
  const restartable = host ? selectedKernels.filter(kernel => kernelSupportsBrowserRestart(kernel)) : []
  const siteKernels = restartable.filter(kernelSupportsBrowserSignedInSites)
  const { byKernel, signingOut, refresh, signOut } = useBrowserSignedInSites(host, siteKernels.map(kernel => kernel.id))

  return (
    <div className="settings-window">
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
            return (
              <div key={`browser:${kernel.id}`}>
                <div className="status-row settings-kernel settings-kernel-management-row settings-app-row" data-settings-app="browser" data-settings-kernel={kernel.id} data-restart={state ?? "idle"}>
                  <span className="desktop-icon-bubble desktop-app-icon settings-app-icon"><Icon name="browser" /></span>
                  <span className="settings-app-identity">
                    <span className="settings-kernel-name">Browser</span>
                  </span>
                  <small className="nav-row-count" data-settings-app-state>{browserStateLabel(state)}</small>
                  <button type="button" className="button-secondary settings-app-action" data-action="restart-browser" disabled={state === "restarting"} aria-label="Restart the browser" onClick={() => { void restart(kernel.id).then(() => { if (supportsSites) void refresh(kernel.id) }, () => {}) }}>Restart</button>
                </div>
                {supportsSites ? (
                  <div className="settings-kernels" data-settings-browser-sites={kernel.id} aria-label="Signed-in sites">
                    {!sitesState || sitesState.status === "loading" ? <small className="nav-row-count" data-signed-in-sites-loading>Checking signed-in sites…</small>
                      : sitesState.status === "stopped" ? <small className="nav-row-count" data-signed-in-sites-stopped>Start the browser to view signed-in sites.</small>
                      : sitesState.status === "error" ? (
                        <div className="status-row settings-kernel settings-kernel-management-row">
                          <small className="nav-row-count" data-signed-in-sites-error>Could not load signed-in sites.</small>
                          <button type="button" className="button-secondary settings-app-action" data-action="refresh-signed-in-sites" onClick={() => { void refresh(kernel.id) }}>Retry</button>
                        </div>
                      ) : sitesState.sites.length === 0 ? <small className="nav-row-count" data-signed-in-sites-empty>No signed-in sites.</small>
                      : sitesState.sites.map(entry => {
                        const busy = signingOut.has(`${kernel.id}:${entry.site}`)
                        return (
                          <div key={entry.site} className="status-row settings-kernel settings-kernel-management-row" data-signed-in-site={entry.site}>
                            <span className="settings-kernel-name">{entry.site}</span>
                            <button type="button" className="button-secondary settings-app-action" data-action="sign-out-site" disabled={busy} aria-label={`Sign out of ${entry.site}`} onClick={() => { void signOut(kernel.id, entry.site) }}>{busy ? "Signing out…" : "Sign out"}</button>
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
    </div>
  )
}
