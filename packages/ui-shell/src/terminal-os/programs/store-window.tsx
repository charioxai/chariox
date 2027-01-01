// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Chariox Store window: browse, search, inspect details, install/update on a chosen machine, open, and uninstall.
import { SettingButton } from "../../design-system/SettingButton.js"
import { SearchInput } from "../../design-system/SearchInput.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { type ReactElement, memo, useEffect, useMemo, useRef, useState } from "react"
import { isSystemAppId, pickDefaultStoreKernel, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { useAppStore, type StoreInstallTracker } from "../data/use-app-store.js"
import { AppIconArtwork } from "../app-icon.js"
import { Icon } from "../icon.js"
import { LiveKernelStatus } from "../kernel-status.js"
import { OptionChooser } from "../lazy-surfaces.js"
import type { UninstallAppTarget, WatchReinstall } from "../uninstall-app-confirm.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { useStore } from "../use-store.js"
import { StoreFeeds, type OpenFeedTurn } from "./store-feeds.js"
import { ensureStoreStyles } from "./store-styles.js"
import "../press-styles.js"

ensureStoreStyles()

type FilterTab = "all" | "installed"

const RING_RADIUS = 13
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS
const INDETERMINATE_OFFSET = RING_CIRCUMFERENCE * 0.72

/**
 * The install ring in place of Get/Install. It fills from what the kernel measured (bytes, then finished steps) and shows
 * no number; while nothing is measured, for example before the Store answers, it turns without a fraction.
 */
function StoreInstallRing({ busy }: { readonly busy: StoreInstallTracker }) {
  const { fraction } = busy
  const measured = fraction !== null
  return (
    <span
      className="store-install-progress"
      role="progressbar"
      aria-label={busy.label}
      {...(measured ? { "aria-valuemin": 0, "aria-valuemax": 100, "aria-valuenow": Math.round(fraction * 100) } : {})}
      data-store-install-progress={measured ? "measured" : "indeterminate"}
      onClick={event => event.stopPropagation()}
    >
      <svg className="store-progress-ring" viewBox="0 0 36 36" aria-hidden="true" data-indeterminate={measured ? undefined : "true"}>
        <circle className="store-progress-track" cx="18" cy="18" r={RING_RADIUS} />
        <circle
          className="store-progress-fill"
          cx="18"
          cy="18"
          r={RING_RADIUS}
          strokeDasharray={RING_CIRCUMFERENCE}
          strokeDashoffset={measured ? RING_CIRCUMFERENCE * (1 - fraction) : INDETERMINATE_OFFSET}
        />
      </svg>
    </span>
  )
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return ""
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

export const StoreWindow = memo(function StoreWindow({
  navigator,
  kernels,
  initialKernelId,
  compact,
  openApp,
  openTurn,
  onAppUninstalled,
  uninstallRevision = 0,
  renderYourApps,
}: {
  readonly navigator: Navigator
  readonly kernels: readonly OutlineKernel[]
  readonly initialKernelId: KernelId | null
  readonly compact: boolean
  readonly openTurn?: OpenFeedTurn
  readonly openApp: (kernelId: KernelId, installationId: string, name: string) => void
  readonly onAppUninstalled?: (target: UninstallAppTarget, watchReinstall: WatchReinstall) => void
  readonly uninstallRevision?: number
  /** Return null until the selected machine has a page for the person's own Apps. */
  readonly renderYourApps?: (scope: { navigator: Navigator; machine: OutlineKernel; query: string }) => ReactElement | null
}) {
  ensureStoreStyles()
  const kernelStore = useStore(navigator.kernels)
  const ownKernels = useMemo(() => kernels.filter(k => !k.shared), [kernels])
  const userPickedRef = useRef(false)
  const [unusableKernelIds, setUnusableKernelIds] = useState<ReadonlySet<KernelId>>(() => new Set())
  const [selectedKernelId, setSelectedKernelId] = useState<KernelId | null>(() =>
    pickDefaultStoreKernel(ownKernels, navigator.kernels.get(), null, initialKernelId, new Set()),
  )

  const windowRef = useRef<HTMLDivElement>(null)
  const searchInputRef = useRef<HTMLInputElement>(null)
  useFastTouchTap(
    windowRef,
    compact,
    "[data-store-section], [data-store-back], [data-store-filter], [data-store-card-action], [data-store-card], [data-store-action], [data-store-machine-picker]",
    ".store-body",
  )
  const targetKernel = ownKernels.find(k => k.id === selectedKernelId) ?? null
  const [machineMenu, setMachineMenu] = useState<HTMLElement | null>(null)
  const [query, setQuery] = useState("")
  const [filter, setFilter] = useState<FilterTab>("all")
  const [selectedAppId, setSelectedAppId] = useState<string | null>(null)
  const [chosen, setSection] = useState<"apps" | "feeds" | "your-apps">("apps")
  const yourApps = targetKernel && renderYourApps?.({ navigator, machine: targetKernel, query })
  const section = chosen === "your-apps" && !yourApps ? "apps" : chosen
  const sections = yourApps ? (["apps", "feeds", "your-apps"] as const) : (["apps", "feeds"] as const)
  useEffect(() => {
    if (chosen !== section) {
      setSection(section)
      setQuery("")
    }
  }, [chosen, section])
  const [feedDetail, setFeedDetail] = useState(false)
  const inspecting = selectedAppId !== null || feedDetail
  const { apps, notConfigured, loading, locked, error, actionError, detail, detailLoading, installs, installing, uninstallingAppId, startInstall, startUninstall, retry } = useAppStore(
    navigator,
    selectedKernelId,
    selectedAppId,
    uninstallRevision,
    onAppUninstalled,
  )

  useEffect(() => {
    if (!selectedKernelId || userPickedRef.current || loading || locked) return
    if (!notConfigured && !error) return
    setUnusableKernelIds(prev => {
      if (prev.has(selectedKernelId)) return prev
      const next = new Set(prev)
      next.add(selectedKernelId)
      return next
    })
  }, [selectedKernelId, notConfigured, error, loading, locked])

  useEffect(() => {
    const current = selectedKernelId ? ownKernels.find(k => k.id === selectedKernelId) ?? null : null
    if (!current) {
      setSelectedKernelId(pickDefaultStoreKernel(ownKernels, kernelStore, null, initialKernelId, unusableKernelIds))
      return
    }
    if (userPickedRef.current) return
    const next = pickDefaultStoreKernel(ownKernels, kernelStore, selectedKernelId, initialKernelId, unusableKernelIds)
    if (next && next !== selectedKernelId) setSelectedKernelId(next)
  }, [ownKernels, kernelStore, initialKernelId, selectedKernelId, unusableKernelIds])

  const machineChoices = useMemo(
    () => ownKernels.map(kernel => ({ value: kernel.id, label: kernel.name })),
    [ownKernels],
  )

  const visibleApps = useMemo(() => {
    const q = query.trim().toLowerCase()
    return apps.filter(app => {
      if (filter === "installed" && app.status === "not_installed") return false
      if (!q) return true
      const hay = `${app.displayName} ${app.appId} ${app.summary} ${app.category}`.toLowerCase()
      return q.split(/\s+/).every(word => hay.includes(word))
    })
  }, [apps, query, filter])

  const activeBusyFor = (appId: string): StoreInstallTracker | null =>
    installs.find(install => install.appId === appId && install.kernelId === selectedKernelId) ?? null

  return (
    <div ref={windowRef} className="store-window" data-store-window data-compact={compact ? "true" : "false"}>
      <header className="store-header" data-has-left={!compact || inspecting ? "true" : undefined}>
        {!compact || inspecting ? (
          <div className="store-header-left">
            {inspecting ? (
              <ActionButton kind="secondary" data-store-back onClick={() => { setSelectedAppId(null); setFeedDetail(false) }}>
                Back
              </ActionButton>
            ) : null}
            {!compact ? (
              <>
                <Icon name="store" />
                <h2 className="store-title">Store</h2>
              </>
            ) : null}
          </div>
        ) : null}
        <div className="store-controls">
          {!inspecting ? (
            <div className="store-search">
              <Icon name="search" />
              <SearchInput
                ref={searchInputRef}
                aria-label="Search Store"
                placeholder="Search Store…"
                data-store-search
                value={query}
                onInput={event => setQuery(event.currentTarget.value)}
              />
              {query ? (
                <button
                  type="button"
                  className="store-search-clear"
                  data-store-search-clear
                  aria-label="Clear search"
                  onClick={() => {
                    setQuery("")
                    searchInputRef.current?.focus()
                  }}
                >
                  <Icon name="close" />
                </button>
              ) : null}
            </div>
          ) : null}
          {targetKernel ? (
            <SettingButton className="store-machine-trigger"
              data-store-machine-picker
              aria-label={`Target machine: ${targetKernel.name}`}
              aria-haspopup="menu"
              aria-expanded={machineMenu !== null}
              onClick={event => setMachineMenu(machineMenu ? null : event.currentTarget)}
            >
              <LiveKernelStatus kernelsStore={navigator.kernels} id={targetKernel.id} name={targetKernel.name} />
              <span>{targetKernel.name}</span>
              <Icon name="chevron" className="store-machine-chevron" />
            </SettingButton>
          ) : null}
        </div>
        {machineMenu && targetKernel ? (
          <OptionChooser
            anchor={machineMenu}
            label="Choose machine"
            selected={targetKernel.id}
            choices={machineChoices}
            renderLabel={choice => (
              <>
                <LiveKernelStatus kernelsStore={navigator.kernels} id={choice.value} name={choice.label} />
                {choice.label}
              </>
            )}
            onClose={() => setMachineMenu(null)}
            onChoose={value => {
              userPickedRef.current = true
              setSelectedKernelId(value as KernelId)
              setMachineMenu(null)
            }}
          />
        ) : null}
      </header>

      <div className="store-body">
        {!inspecting && (
          <div className="view-tabs" role="tablist" aria-label="Store">
            {sections.map(item => (
              <button key={item} type="button" className="view-tab" role="tab" data-store-section={item}
                aria-selected={section === item} onClick={() => {
                  if (section === item) return
                  setSection(item)
                  setQuery("")
                  setFilter("all")
                }}>
                {item === "apps" ? "Apps" : item === "feeds" ? "Feeds" : "Your Apps"}
              </button>
            ))}
          </div>
        )}
        {!targetKernel ? (
          <div className="store-empty" data-store-no-machine>
            <p>{section === "feeds" ? "Connect a machine to browse Feeds." : "Connect a machine to browse and install Apps from the Store."}</p>
          </div>
        ) : section === "your-apps" ? (
          <div data-store-your-apps="">{yourApps}</div>
        ) : section === "feeds" ? (
          <StoreFeeds navigator={navigator} kernels={ownKernels} machine={targetKernel}
            query={query} detail={feedDetail} inspect={() => setFeedDetail(true)} openTurn={openTurn} />
        ) : selectedAppId ? (
          detailLoading && !detail ? (
            <div className="store-empty" data-deferred-loading="true"><p>Loading App details…</p></div>
          ) : detail ? (
            <div className="store-detail" data-store-detail={detail.appId}>
              <div className="store-detail-top">
                <div className="store-detail-hero">
                  <span className="store-detail-icon">
                    {detail.iconDataUrl ? (
                      <AppIconArtwork src={detail.iconDataUrl} />
                    ) : (
                      <span className="store-card-monogram">
                        {[...detail.displayName][0]?.toUpperCase()}
                      </span>
                    )}
                  </span>
                  <div className="store-detail-heading">
                    <h2>{detail.displayName}</h2>
                    <small className="store-detail-publisher">
                      <span>{detail.publisher.name}</span>
                      {detail.publisher.verified ? <span className="store-verified-badge" data-store-verified>Verified</span> : null}
                      <span>· v{detail.version}</span>
                      {detail.packageBytes > 0 ? <span>· {formatBytes(detail.packageBytes)}</span> : null}
                    </small>
                  </div>
                </div>

                <div className="store-action" data-widest={`Install on ${targetKernel.name}`}>
                  {detail.status === "installed" && detail.installationId ? (
                    <div className="store-detail-actions">
                      <ActionButton
                        kind="inverted"
                        data-store-action="open"
                        disabled={uninstallingAppId === detail.appId}
                        onClick={() => openApp(targetKernel.id, detail.installationId!, detail.displayName)}
                      >
                        Open
                      </ActionButton>
                      {!isSystemAppId(detail.appId) ? (
                        <ActionButton
                          kind="danger"
                          data-store-action="uninstall"
                          disabled={uninstallingAppId === detail.appId}
                          aria-label={`Uninstall ${detail.displayName} from ${targetKernel.name}`}
                          onClick={() => void startUninstall(detail, targetKernel.name)}
                        >
                          {uninstallingAppId === detail.appId ? "Uninstalling…" : "Uninstall"}
                        </ActionButton>
                      ) : null}
                    </div>
                  ) : activeBusyFor(detail.appId) ? (
                    <StoreInstallRing busy={activeBusyFor(detail.appId)!} />
                  ) : detail.status === "update_available" ? (
                    <div className="store-detail-actions">
                      <ActionButton
                        kind="inverted"
                        data-store-action="update"
                        disabled={installing || uninstallingAppId === detail.appId}
                        onClick={() => void startInstall(detail)}
                      >
                        {`Update on ${targetKernel.name}`}
                      </ActionButton>
                      {detail.installationId && !isSystemAppId(detail.appId) ? (
                        <ActionButton
                          kind="danger"
                          data-store-action="uninstall"
                          disabled={installing || uninstallingAppId === detail.appId}
                          aria-label={`Uninstall ${detail.displayName} from ${targetKernel.name}`}
                          onClick={() => void startUninstall(detail, targetKernel.name)}
                        >
                          {uninstallingAppId === detail.appId ? "Uninstalling…" : "Uninstall"}
                        </ActionButton>
                      ) : null}
                    </div>
                  ) : (
                    <ActionButton
                      kind="inverted"
                      data-store-action="install"
                      disabled={installing}
                      onClick={() => void startInstall(detail)}
                    >
                      {`Install on ${targetKernel.name}`}
                    </ActionButton>
                  )}
                </div>
              </div>

              {actionError && actionError.appId === detail.appId ? (
                <small className="store-action-error" role="alert" data-store-action-error>{actionError.message}</small>
              ) : null}

              <section className="store-detail-section">
                <h3>About</h3>
                <p>{detail.description}</p>
              </section>

              <section className="store-detail-section" data-store-access-section>
                <h3>What it can access</h3>
                <ul className="store-access-list">
                  {detail.accessSummary.map(line => <li key={line}>{line}</li>)}
                </ul>
              </section>
            </div>
          ) : (
            <div className="store-empty" data-store-locked={locked ? "true" : undefined}>
              {error ? <p role="alert" data-store-error>{error}</p> : <p>App not found.</p>}
            </div>
          )
        ) : (
          <>
            <div className="store-filters" role="group" aria-label="Filter Store Apps">
              <button type="button" className="store-filter-chip" aria-pressed={filter === "all"} data-store-filter="all" onClick={() => setFilter("all")}>All</button>
              <button type="button" className="store-filter-chip" aria-pressed={filter === "installed"} data-store-filter="installed" onClick={() => setFilter("installed")}>Installed</button>
            </div>

            {error && apps.length === 0 && !notConfigured ? (
              <div className="store-empty" data-store-locked={locked ? "true" : undefined}>
                <p role="alert" data-store-error>{error}</p>
                <ActionButton kind="secondary" onClick={retry}>Retry</ActionButton>
              </div>
            ) : notConfigured ? (
              <div className="store-empty" data-store-not-configured>
                <p>{notConfigured}</p>
              </div>
            ) : loading && apps.length === 0 ? (
              <div className="store-empty" data-deferred-loading="true"><p>Loading Store…</p></div>
            ) : visibleApps.length === 0 ? (
              <div className="store-empty" data-store-empty>
                <p>{filter === "installed" ? `No Store Apps installed on ${targetKernel.name} yet.` : "No matching Apps found."}</p>
              </div>
            ) : (
              <div className="store-grid" data-store-grid>
                {visibleApps.map(app => {
                  const busy = activeBusyFor(app.appId)
                  return (
                    <div
                      key={app.appId}
                      className="store-card"
                      data-store-card={app.appId}
                      role="button"
                      tabIndex={0}
                      onClick={() => setSelectedAppId(app.appId)}
                      onKeyDown={event => {
                        if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) {
                          event.preventDefault()
                          setSelectedAppId(app.appId)
                        }
                      }}
                    >
                      <span className="store-card-icon">
                        {app.iconDataUrl ? (
                          <AppIconArtwork src={app.iconDataUrl} />
                        ) : (
                          <span className="store-card-monogram">
                            {[...app.displayName][0]?.toUpperCase()}
                          </span>
                        )}
                      </span>
                      <div className="store-card-meta">
                        <div className="store-card-title-row">
                          <span className="store-card-name">{app.displayName}</span>
                          {app.publisher.verified ? (
                            <span className="store-verified-check" title="Verified publisher" aria-label="Verified publisher" data-store-card-verified>
                              <Icon name="check" />
                            </span>
                          ) : null}
                        </div>
                        <small className="store-card-summary">{app.summary}</small>
                        <small className="store-card-sub">{app.category} · v{app.version}</small>
                      </div>
                      <div className="store-action" data-widest="Update">
                        {app.status === "installed" && app.installationId ? (
                          <ActionButton
                            kind="secondary" className="store-status-pill"
                            data-store-card-action="open"
                            onClick={event => {
                              event.stopPropagation()
                              openApp(targetKernel.id, app.installationId!, app.displayName)
                            }}
                          >
                            Open
                          </ActionButton>
                        ) : busy ? (
                          <StoreInstallRing busy={busy} />
                        ) : app.status === "update_available" ? (
                          <ActionButton
                            kind="inverted" className="store-status-pill"
                            data-store-card-action="update"
                            disabled={installing}
                            onClick={event => {
                              event.stopPropagation()
                              void startInstall(app)
                            }}
                          >
                            Update
                          </ActionButton>
                        ) : (
                          <ActionButton
                            kind="inverted" className="store-status-pill"
                            data-store-card-action="install"
                            disabled={installing}
                            onClick={event => {
                              event.stopPropagation()
                              void startInstall(app)
                            }}
                          >
                            Get
                          </ActionButton>
                        )}
                      </div>
                      {actionError && actionError.appId === app.appId ? (
                        <small className="store-card-error" role="alert" data-store-action-error>{actionError.message}</small>
                      ) : null}
                    </div>
                  )
                })}
              </div>
            )}
          </>
        )}
      </div>
    </div>
  )
})
