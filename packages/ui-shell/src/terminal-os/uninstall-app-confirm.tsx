// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared confirmation dialog for uninstalling a Chariox App from Desktop, Launcher, Dock, Phone, or Settings > Apps.
// Always calls the existing UninstallApp kernel request via terminal-domain with expected_generation and optional delete_data.
import { Checkbox } from "../design-system/Checkbox.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { SteadyLabel } from "../design-system/SteadyLabel.js"
import { memo, useState } from "react"
import { uninstallInstalledApp, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { appInstallationsResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"

import { Overlay } from "./overlay.js"
import { useCompact } from "./use-compact.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { uninstallAppConfirmStyles } from "./uninstall-app-confirm-styles.js"

warmHeadStyle("uninstall-app-confirm", uninstallAppConfirmStyles)

export interface UninstallAppTarget {
  readonly kernelId: KernelId
  readonly kernelName: string
  readonly installationId: string
  readonly appId: string
  readonly name: string
  readonly channel?: "dev" | "release"
  readonly generation?: string
}

export type WatchReinstall = (dismiss: () => void) => () => void

const uninstallLabels = ["Uninstall", "Uninstalling…"] as const

const UninstallAppConfirm = memo(function UninstallAppConfirm({ navigator, target, host, onClose, onUninstalled }: {
  readonly navigator: Navigator
  readonly target: UninstallAppTarget
  readonly host?: HTMLElement
  readonly onClose: () => void
  readonly onUninstalled: (target: UninstallAppTarget, watchReinstall: WatchReinstall) => void
}) {
  useHeadStyle("uninstall-app-confirm", uninstallAppConfirmStyles)
  const compact = useCompact()
  const [deleteData, setDeleteData] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const confirm = async () => {
    if (busy) return
    setBusy(true)
    setError(null)
    const outcome = await uninstallInstalledApp(navigator, {
      kernelId: target.kernelId,
      installationId: target.installationId,
      appId: target.appId,
      ...(target.generation ? { generation: target.generation } : {}),
      deleteData,
    })
    if (!outcome.ok) {
      setError(outcome.message)
      setBusy(false)
      return
    }
    onUninstalled(target, dismiss => navigator.watchKernelResource(target.kernelId, appInstallationsResource, undefined, {}, apps => {
      // The first delivery can still be the cached release from before removal.
      const restored = apps.some(app => {
        if (!app.hasActiveRelease || app.appId !== target.appId) return false
        if (app.installationId !== target.installationId) {
          return deleteData && app.channel !== "dev" && target.channel !== "dev"
        }
        return app.generation !== undefined && BigInt(app.generation) > BigInt(outcome.removedGeneration)
      })
      if (restored) dismiss()
    }))
  }

  return (
    <Overlay label={`Uninstall ${target.name}`} className="app-popup uninstall-app-popup short-sheet" layer="app-popup-layer uninstall-app-popup-layer" host={host} deferFocus={compact ? "after-transition" : false} onClose={busy ? () => {} : onClose}>
      <div className="app-popup-body" data-uninstall-app-confirm={target.installationId}>
        <p className="uninstall-app-title">Uninstall {target.name}?</p>
        <p className="uninstall-app-note">Removes {target.name} from {target.kernelName}.</p>
        <label className="uninstall-app-checkbox">
          <Checkbox data-uninstall-delete-data checked={deleteData} disabled={busy} onChange={event => setDeleteData(event.currentTarget.checked)} />
          <span>Also delete its data</span>
        </label>
        {error ? <p className="uninstall-app-error" role="alert">{error}</p> : null}
        <div className="dialog-actions">
          <ActionButton kind="secondary" data-autofocus data-action="cancel-uninstall-app" disabled={busy} onClick={onClose}>Cancel</ActionButton>
          <ActionButton kind="danger" data-solid="true" data-action="confirm-uninstall-app" disabled={busy} onClick={() => void confirm()}><SteadyLabel label={busy ? "Uninstalling…" : "Uninstall"} states={uninstallLabels} /></ActionButton>
        </div>
      </div>
    </Overlay>
  )
})

export default UninstallAppConfirm
