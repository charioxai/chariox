// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Notifications (lazy-loaded chunk): per-App and per-agent-kind notification delivery switches (Allow, Banner, Sound).
import { Switch } from "../design-system/Switch.js"
import { memo, useMemo } from "react"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import {
  desktopAppsResource,
  type AppNotificationRule,
  type ClientStorage,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import type { NotificationAgentKind } from "@chariox/terminal-os-model"
import { notificationAppKernelsSummary, usePersonInboxAppRules, useSetAppNotificationRule } from "./data/use-notification-center-inbox.js"
import { useNotificationPreferences } from "./data/use-notification-preferences.js"
import { useOptionalHolders } from "./data/use-resource.js"
import { AppIconArtwork } from "./app-icon.js"
import { Icon } from "./icon.js"
import { ListLoadFailed, useDirectoryListState } from "./list-load-state.js"
import { originIconName } from "./notification-center/origin-badge.js"
import "./press-styles.js"

const settingsNotificationsStyles = `
.terminal-os .settings-notif-list { display:grid; gap:calc(var(--density-gap) * 1.25); min-width:0; }
.terminal-os .settings-notif-card { display:grid; gap:0; border:var(--rule); border-radius:var(--density-radius); background:var(--panel); overflow:hidden; min-width:0; }
.terminal-os .settings-notif-head { display:flex; align-items:center; gap:var(--density-gap); padding:var(--density-gap) calc(var(--density-gap) * 1.5); border-bottom:var(--rule); color:var(--ink); font-weight:600; min-width:0; }
.terminal-os .settings-notif-icon { width:var(--nav-compact-icon-size); height:var(--nav-compact-icon-size); flex:0 0 auto; color:var(--muted); }
.terminal-os .settings-notif-app-icon { border-radius:calc(var(--density-radius) / 2); object-fit:cover; display:block; }
.terminal-os .settings-notif-switches { display:grid; min-width:0; }
.terminal-os .settings-notif-switch-row { display:flex; align-items:center; justify-content:space-between; gap:var(--density-gap); min-height:var(--density-row); padding:calc(var(--density-pad-block) * 1.25) calc(var(--density-gap) * 1.5); color:var(--ink); cursor:var(--cursor-pointer); }
.terminal-os .settings-notif-switch-row + .settings-notif-switch-row { border-top:var(--rule); }
.terminal-os .settings-notif-switch-row[data-disabled="true"] { color:var(--muted); cursor:var(--cursor-default); }
.terminal-os .settings-notif-note { margin:0; color:var(--muted); }
@keyframes settings-notif-deferred-reveal { from { opacity:0; } to { opacity:1; } }
.terminal-os .settings-notif-note[data-deferred-loading="true"] { animation:settings-notif-deferred-reveal var(--motion-120) ease calc(var(--ms) * 300) both; }
@media (max-width: 700px) {
  .terminal-os .settings-notif-switch-row { min-height:var(--touch-target); }
}
`
warmHeadStyle("settings-notifications", settingsNotificationsStyles)

const agentKindRows: readonly { readonly kind: NotificationAgentKind; readonly label: string; readonly icon: string }[] = [
  { kind: "room_agent", label: "Room agents", icon: "agent" },
  { kind: "assistant", label: "Assistants", icon: "star" },
  { kind: "chariox", label: "Chariox", icon: "bolt" },
]

function NotificationSwitchRow({
  label,
  controlName,
  toggle,
  checked,
  disabled = false,
  onChange,
}: {
  readonly label: string
  readonly controlName: string
  readonly toggle: "enabled" | "banner" | "sound"
  readonly checked: boolean
  readonly disabled?: boolean
  readonly onChange: (next: boolean) => void
}) {
  return (
    <label className="settings-notif-switch-row" data-disabled={disabled ? "true" : undefined}>
      <span>{label}</span>
      <Switch
        className="device-switch"
        aria-label={`${controlName}: ${label}`}
        data-rule-toggle={toggle}
        checked={checked}
        disabled={disabled}
        onChange={event => onChange(event.currentTarget.checked)}
      />
    </label>
  )
}

const SettingsNotificationsPage = memo(function SettingsNotificationsPage({
  navigator,
  kernels,
  storage,
  principal,
}: {
  readonly navigator: Navigator
  readonly kernels: readonly OutlineKernel[]
  readonly storage: ClientStorage
  readonly principal: string | null
}) {
  const appRules = usePersonInboxAppRules(kernels, "all")
  const setAppRule = useSetAppNotificationRule(navigator)
  const appHolders = useOptionalHolders(desktopAppsResource)
  const [prefs, updatePrefs] = useNotificationPreferences(storage, principal)

  const appIcons = useMemo(() => {
    const icons = new Map<string, string>()
    for (const holder of appHolders) {
      for (const app of holder.data) {
        if (app.icon && !icons.has(app.appId)) icons.set(app.appId, app.icon)
      }
    }
    return icons
  }, [appHolders])

  const { activeIds, hasWaitingMachine, hasConnectedMachine, hasOutdatedMachine } = useMemo(
    () => notificationAppKernelsSummary(kernels),
    [kernels],
  )

  // Include installed apps that have not yet appeared in appRules so every installed App (e.g. ToDo) is manageable here.
  const mergedApps = useMemo(() => {
    const byId = new Map(appRules.map(row => [row.appId, row]))
    for (const holder of appHolders) {
      if (!holder.kernel || !activeIds.includes(holder.kernel)) continue
      for (const app of holder.data) {
        if (!byId.has(app.appId)) {
          byId.set(app.appId, {
            appId: app.appId,
            displayName: app.name,
            rule: "banner_and_sound" as AppNotificationRule,
            kernelIds: [holder.kernel],
          })
        }
      }
    }
    return [...byId.values()]
  }, [appRules, appHolders, activeIds])
  const appListState = useDirectoryListState(navigator, { hasItems: mergedApps.length > 0 })

  const setAppEnabled = (kernelIds: readonly KernelId[], appId: string, displayName: string, nextEnabled: boolean) => {
    const nextRule: AppNotificationRule = nextEnabled ? "banner_and_sound" : "off"
    void setAppRule.run(kernelIds, appId, displayName, nextRule)
  }

  const setAppBanner = (kernelIds: readonly KernelId[], appId: string, displayName: string, nextBanner: boolean) => {
    const nextRule: AppNotificationRule = nextBanner ? "banner_and_sound" : "center_only"
    void setAppRule.run(kernelIds, appId, displayName, nextRule)
  }

  // Kernel AppNotificationRule currently only distinguishes banner_and_sound | center_only | off;
  // banner-on with sound-off keeps banner_and_sound on the kernel and suppresses chime playback in NotificationBanners.
  const setAppSound = (appId: string, nextSound: boolean) => {
    updatePrefs(current => ({
      ...current,
      appSound: { ...current.appSound, [appId]: nextSound },
    }))
  }

  const setKindField = (kind: NotificationAgentKind, field: "enabled" | "banner" | "sound", value: boolean) => {
    updatePrefs(current => ({
      ...current,
      kinds: {
        ...current.kinds,
        [kind]: { ...current.kinds[kind], [field]: value },
      },
    }))
  }

  useHeadStyle("settings-notifications", settingsNotificationsStyles)
  return (
    <div className="settings-window" data-settings-notifications>
      <h3 className="settings-window-section" data-owner-view-row>Notifications</h3>
      <p className="settings-notif-note">Choose which Apps and agents can notify you, and whether they show a banner or play a sound.</p>

      <h4 className="settings-window-section">Apps</h4>
      {appListState.state === "loading" || (mergedApps.length === 0 && hasWaitingMachine) ? (
        <p className="settings-notif-note" data-deferred-loading="true" data-notifications-loading="true">Loading App notifications…</p>
      ) : appListState.state === "failed" ? (
        <ListLoadFailed
          layout="inline"
          message="Couldn’t load App notifications."
          onRetry={appListState.retry}
          className="settings-notif-note"
          retryAction="notifications-retry"
          wrapperProps={{ "data-notifications-error": "" }}
        />
      ) : mergedApps.length === 0 ? (
        <p className="settings-notif-note" data-notifications-empty={hasConnectedMachine ? "connected" : hasOutdatedMachine ? "needs-update" : "none"}>
          {hasConnectedMachine
            ? "No App notifications to manage on your connected machines."
            : hasOutdatedMachine
              ? "Update Chariox on your machine to manage App notifications."
              : "Connect a machine to manage App notifications."}
        </p>
      ) : (
        <div className="settings-notif-list" role="list" aria-label="App notifications">
          {mergedApps.map(row => {
            const enabled = row.rule !== "off"
            const banner = row.rule === "banner_and_sound"
            const sound = banner && (prefs.appSound[row.appId] ?? true)
            const iconUrl = appIcons.get(row.appId) ?? null
            return (
              <div key={row.appId} className="settings-notif-card" role="listitem" data-app-rule-row={row.appId}>
                <div className="settings-notif-head">
                  {iconUrl
                    ? <AppIconArtwork src={iconUrl} className="settings-notif-icon settings-notif-app-icon" />
                    : <Icon name={originIconName({ kind: "app", label: row.displayName, appId: row.appId, appName: row.displayName, agentId: null, agentName: null, roomTitle: null, itemTarget: null })} className="settings-notif-icon" />}
                  <span>{row.displayName}</span>
                </div>
                <div className="settings-notif-switches" role="group" aria-label={`${row.displayName} notifications`}>
                  <NotificationSwitchRow
                    label="Allow notifications"
                    controlName={row.displayName}
                    toggle="enabled"
                    checked={enabled}
                    onChange={next => setAppEnabled(row.kernelIds, row.appId, row.displayName, next)}
                  />
                  <NotificationSwitchRow
                    label="Banner"
                    controlName={row.displayName}
                    toggle="banner"
                    checked={banner}
                    disabled={!enabled}
                    onChange={next => setAppBanner(row.kernelIds, row.appId, row.displayName, next)}
                  />
                  <NotificationSwitchRow
                    label="Sound"
                    controlName={row.displayName}
                    toggle="sound"
                    checked={sound}
                    disabled={!enabled || !banner}
                    onChange={next => setAppSound(row.appId, next)}
                  />
                </div>
              </div>
            )
          })}
        </div>
      )}

      <h4 className="settings-window-section">Agents and system</h4>
      <div className="settings-notif-list" role="list" aria-label="Agent and system notifications">
        {agentKindRows.map(row => {
          const pref = prefs.kinds[row.kind]
          const banner = pref.enabled && pref.banner
          const sound = banner && pref.sound
          return (
            <div key={row.kind} className="settings-notif-card" role="listitem" data-kind-rule-row={row.kind}>
              <div className="settings-notif-head">
                <Icon name={row.icon} className="settings-notif-icon" />
                <span>{row.label}</span>
              </div>
              <div className="settings-notif-switches" role="group" aria-label={`${row.label} notifications`}>
                <NotificationSwitchRow
                  label="Allow notifications"
                  controlName={row.label}
                  toggle="enabled"
                  checked={pref.enabled}
                  onChange={next => setKindField(row.kind, "enabled", next)}
                />
                <NotificationSwitchRow
                  label="Banner"
                  controlName={row.label}
                  toggle="banner"
                  checked={banner}
                  disabled={!pref.enabled}
                  onChange={next => setKindField(row.kind, "banner", next)}
                />
                <NotificationSwitchRow
                  label="Sound"
                  controlName={row.label}
                  toggle="sound"
                  checked={sound}
                  disabled={!pref.enabled || !pref.banner}
                  onChange={next => setKindField(row.kind, "sound", next)}
                />
              </div>
            </div>
          )
        })}
      </div>
    </div>
  )
})

export default SettingsNotificationsPage
