// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Software Update (row 989): shows ONLY the machine selected in the desktop top-bar chip (no picker inside,
// no all-machines list, no machine name inside).
// Chariox sits in its own system-update block at the top ("Chariox <from> → <to>", "What's new" link, primary Update
// button, restart note, and "Update on all machines"); providers (Codex, Claude, Antigravity, OpenCode) follow in a
// "Providers" list with Update all / Update all machines at the top and Update + "Update on all machines" on each line.
// Uses the shared SettingsRow component.
import { MenuChoice } from "../design-system/MenuChoice.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useContext, useEffect, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"

import { componentName, componentUpdateFailureText, kernelConnectivityLabel, matchingUpdatesAcrossMachines, needsUpdate, updatable, updateThenRestartHint, type ComponentUpdateLine, type OutlineKernel } from "@chariox/terminal-domain"

import type { ComponentUpdates } from "./data/use-component-updates.js"
import { Icon } from "./icon.js"
import { NotSavingContext, OlderMachineUpdateContext } from "./kernel-status.js"
import { PhoneSheet } from "./phone-sheet.js"
import { DelayedLoadingMark } from "./programs/files/delayed-loading-mark.js"
import { useSelectedMachine } from "./selected-machine.js"
import { SettingsRow } from "./settings-row.js"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import "./press-styles.js"

const UpdateRowMenu = memo(function UpdateRowMenu({ line, onSkip }: { readonly line: ComponentUpdateLine; readonly onSkip: () => void }) {
  const compact = useCompact()
  const trigger = useRef<HTMLButtonElement>(null)
  const panel = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  const name = componentName(line.entry.componentId)
  useChoiceMenu(open ? trigger.current : null, panel, () => setOpen(false), null, "auto", true, true)
  useFastTouchTap(panel, compact && open, 'button[role="menuitem"]:not(:disabled)', ".machines-menu, .agent-option-choices")
  return (
    <>
      <ToolbarButton
        ref={trigger}
        className="window-action"
        data-update-menu={line.entry.installId}
        label={`More actions for ${name}`}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(value => !value)}
      >
        <Icon name="more-vertical" />
      </ToolbarButton>
      {open && trigger.current ? createPortal(
        <div ref={panel} className="provider-menu machines-menu" role="menu" aria-label={`More actions for ${name}`} data-update-menu-panel={line.entry.installId}>
          <PhoneSheet back={() => setOpen(false)} opener={trigger.current} deferFocus={compact} />
          <div className="agent-option-choices">
            <MenuChoice
              role="menuitem"
              data-action="skip-component-update"
              onClick={() => { setOpen(false); onSkip() }}
            >
              Skip this version
            </MenuChoice>
          </div>
        </div>,
        trigger.current.closest(".shell") ?? trigger.current.ownerDocument.body,
      ) : null}
    </>
  )
})

const versions = ({ entry }: ComponentUpdateLine) => [entry.installedVersion, entry.availableVersion].filter(version => version !== null).join(" → ")

const charioxReleaseUrl = (version: string | null) =>
  version ? `https://github.com/charioxai/chariox/releases/tag/v${encodeURIComponent(version)}` : "https://github.com/charioxai/chariox/releases"

function countSummary(autoReadyCount: number, manualCount: number, applyingCount: number): string {
  const parts: string[] = []
  if (autoReadyCount > 0) {
    parts.push(`${autoReadyCount} ${autoReadyCount === 1 ? "update" : "updates"} ready`)
  }
  if (manualCount > 0) {
    parts.push(
      autoReadyCount > 0
        ? `${manualCount} manual`
        : `${manualCount} ${manualCount === 1 ? "manual update" : "manual updates"}`,
    )
  }
  if (applyingCount > 0) {
    parts.push(parts.length > 0 ? `${applyingCount} updating` : "Updating…")
  }
  return parts.join(" · ") || "Updating…"
}

const CopyManualCommandButton = memo(function CopyManualCommandButton({
  command,
  name,
  className,
}: {
  readonly command: string
  readonly name: string
  readonly className: string
}) {
  const [copied, setCopied] = useState(false)
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  useEffect(() => () => { if (timer.current !== null) clearTimeout(timer.current) }, [])
  const copy = () => {
    const clipboard = globalThis.navigator?.clipboard
    if (!clipboard || typeof clipboard.writeText !== "function") {
      reportUiError("software-update.copy", new Error("This browser does not let Chariox copy."))
      return
    }
    void clipboard.writeText(command).then(() => {
      setCopied(true)
      if (timer.current !== null) clearTimeout(timer.current)
      timer.current = setTimeout(() => { setCopied(false); timer.current = null }, 2000)
    }, error => { reportUiError("software-update.copy", error) })
  }
  return (
    <button
      type="button"
      className={className}
      data-action="copy-manual-update"
      aria-label={`Copy update command for ${name}`}
      onClick={copy}
    >
      {copied ? "Copied" : "Copy command"}
    </button>
  )
})

function manualUpdateDetail(entry: ComponentUpdateLine["entry"]): ReactNode {
  const instruction = entry.manualInstruction?.trim() || null
  return (
    <span className="software-update-manual" data-update-manual={entry.installId}>
      {instruction
        ? <>Update manually: <code>{instruction}</code></>
        : "Update manually on this machine — cannot be updated from Software Update."}
    </span>
  )
}

/** The notice of a machine that can no longer save sends the person here to look for this one thing. */
const noNewerChariox = "No newer Chariox yet. Look here again later."
/** Matches ReloadNotice when this machine is older than the page and Software Update has no Chariox update for it. */
const olderMachineCannotUpdateHere = "This machine needs an update, and can’t be updated from here."

export const SoftwareUpdate = memo(function SoftwareUpdate({
  updates,
  renderOutdatedUpgrade,
  onOpenMachines,
}: {
  readonly updates: ComponentUpdates
  readonly renderOutdatedUpgrade?: ((kernel: OutlineKernel) => ReactNode) | undefined
  readonly onOpenMachines?: (() => void) | undefined
}) {
  // The one machine the top-bar chip selected; another machine's updates are read by selecting it there.
  const selectedKernel = useSelectedMachine().kernel
  const selectedKernelId = selectedKernel?.id ?? null
  const { view, outcomes, check, apply, skip, ownMachinesCount, machineIdForKernel, reportedForMachine, pendingForMachine } = updates
  useEffect(check, [check])
  const outdated = Boolean(selectedKernel && needsUpdate(selectedKernel))

  const selectedMachineId = machineIdForKernel(selectedKernelId)
  const lines = selectedMachineId ? view.lines.filter(line => line.entry.machineId === selectedMachineId) : []
  const machineReported = reportedForMachine(selectedMachineId)
  const pending = !machineReported && pendingForMachine(selectedMachineId)
  const notSaving = useContext(NotSavingContext).has(selectedKernelId ?? "")
  const olderThanPage = useContext(OlderMachineUpdateContext).has(selectedKernelId ?? "")

  const charioxLine = lines.find(line => line.entry.componentId === "chariox") ?? null
  const providerLines = lines.filter(line => line.entry.componentId !== "chariox")

  const busy = (line: ComponentUpdateLine) => line.entry.status === "applying" || outcomes.get(line.entry.installId) === "sending"
  const failureOf = (line: ComponentUpdateLine): string | null => {
    if (busy(line)) return null
    if (outcomes.get(line.entry.installId) === "unsent") return "Not updated yet."
    return line.entry.status === "failed" ? componentUpdateFailureText(line.entry.failure) : null
  }

  const charioxRunning = charioxLine ? busy(charioxLine) : false
  const charioxFailure = charioxLine ? failureOf(charioxLine) : null
  const charioxHasPrimary = Boolean(charioxLine && !charioxRunning && (charioxFailure || charioxLine.entry.status === "available"))
  const charioxManual = Boolean(charioxLine && !charioxRunning && !charioxFailure && charioxLine.entry.status === "manual")
  const charioxManualInstruction = charioxManual ? charioxLine?.entry.manualInstruction?.trim() || null : null
  const charioxAllMachines = charioxLine ? matchingUpdatesAcrossMachines(view.lines, [charioxLine], busy) : []

  const providerAutoWaiting = providerLines.filter(line => updatable(line.entry) && !busy(line))
  const providerManualWaiting = providerLines.filter(line => line.entry.status === "manual" && !busy(line))
  const providerAllMachinesWaiting = matchingUpdatesAcrossMachines(view.lines, providerLines, busy)
  const providerApplying = providerLines.filter(busy).length

  const lineActions = (line: ComponentUpdateLine, primary: boolean) => {
    const { entry } = line
    const name = componentName(entry.componentId)
    const running = busy(line)
    const failure = failureOf(line)
    if (running) return <span className="software-update-status">Updating…</span>
    const allForComponent = matchingUpdatesAcrossMachines(view.lines, [line], busy)
    const buttonClass = primary ? "button-inverted" : "button-secondary"
    const rowMenu = entry.availableVersion ? <UpdateRowMenu line={line} onSkip={() => skip(line)} /> : null
    if (failure) {
      return (
        <div className="software-update-actions">
          {rowMenu}
          {ownMachinesCount > 1 ? (
            <button
              type="button"
              className="apply-to-all-machines software-update-inline-all"
              data-action="update-component-all-machines"
              disabled={allForComponent.length === 0}
              onClick={() => apply(allForComponent)}
            >
              Update on all machines
            </button>
          ) : null}
          <button
            type="button"
            className={buttonClass}
            data-action="retry-component-update"
            aria-label={`Update ${name} again`}
            onClick={() => apply([line])}
          >
            Retry
          </button>
        </div>
      )
    }
    if (entry.status === "available") {
      return (
        <div className="software-update-actions">
          {rowMenu}
          {ownMachinesCount > 1 ? (
            <button
              type="button"
              className="apply-to-all-machines software-update-inline-all"
              data-action="update-component-all-machines"
              disabled={allForComponent.length === 0}
              onClick={() => apply(allForComponent)}
            >
              Update on all machines
            </button>
          ) : null}
          <button
            type="button"
            className={buttonClass}
            data-action="update-component"
            aria-label={`Update ${name}`}
            onClick={() => apply([line])}
          >
            Update
          </button>
        </div>
      )
    }
    if (entry.status === "manual") {
      const instruction = entry.manualInstruction?.trim() || null
      return rowMenu || instruction ? (
        <div className="software-update-actions">
          {rowMenu}
          {instruction ? <CopyManualCommandButton command={instruction} name={name} className={buttonClass} /> : null}
        </div>
      ) : null
    }
    return rowMenu ? <div className="software-update-actions">{rowMenu}</div> : null
  }

  const providerRow = (line: ComponentUpdateLine) => {
    const { entry } = line
    const name = componentName(entry.componentId)
    const failure = failureOf(line)
    const manual = !busy(line) && !failure && entry.status === "manual"
    return (
      <SettingsRow
        key={entry.installId}
        label={`${name} ${versions(line)}`}
        detail={failure ? <span role="status" className="software-update-error" data-update-failure={entry.installId}>{failure}</span> : manual ? manualUpdateDetail(entry) : undefined}
        action={lineActions(line, false)}
        className="settings-kernel-management-row software-update-row"
        data-update-line={entry.installId}
        data-update-status={entry.status}
        data-update-has-error={failure ? "true" : undefined}
      />
    )
  }

  return (
    <div className="settings-window" data-software-update data-selected-machine={selectedMachineId ?? ""}>
      <h2 className="settings-window-title">Software Update</h2>

      {outdated && selectedKernel ? (
        <section className="software-update-system" aria-label="Machine update required" data-outdated-machine-update>
          <div className="software-update-system-head">
            <div className="software-update-system-title">
              <span className="settings-kernel-name">Update needed</span>
            </div>
            <div className="software-update-actions">
              {onOpenMachines ? (
                <ActionButton
                  kind="secondary"
                  data-action="open-machines-settings"
                  onClick={onOpenMachines}
                >
                  Open Machines
                </ActionButton>
              ) : null}
              {renderOutdatedUpgrade ? renderOutdatedUpgrade(selectedKernel) : null}
            </div>
          </div>
          <p className="software-update-note">{kernelConnectivityLabel(selectedKernel)}</p>
          <p className="software-update-note">{updateThenRestartHint}. Run Chariox Setup with --upgrade on that machine, or manage it in Machines.</p>
        </section>
      ) : lines.length === 0 ? (
        pending ? (
          <DelayedLoadingMark />
        ) : olderThanPage ? (
          <div className="settings-kernels">
            <SettingsRow
              label="Update needed"
              detail={olderMachineCannotUpdateHere}
              className="software-update-row settings-row-wraps"
              data-older-machine-update="true"
            />
          </div>
        ) : (
          <div className="settings-kernels">
            <SettingsRow
              label={!machineReported ? "No machine reports its updates yet." : notSaving ? noNewerChariox : "Everything is up to date."}
              className="software-update-row"
              data-update-empty
            />
          </div>
        )
      ) : (
        <>
          {charioxLine ? (
            <section
              className="software-update-system"
              aria-label="Chariox system update"
              data-chariox-update
              data-update-line={charioxLine.entry.installId}
              data-update-status={charioxLine.entry.status}
            >
              <div className="software-update-system-head">
                <div className="software-update-system-title">
                  <span className="settings-kernel-name">Chariox {versions(charioxLine)}</span>
                  <a
                    href={charioxReleaseUrl(charioxLine.entry.availableVersion)}
                    target="_blank"
                    rel="noreferrer"
                    className="software-update-link"
                    data-action="chariox-whats-new"
                  >
                    What&apos;s new
                  </a>
                </div>
                {charioxRunning ? (
                  <span className="software-update-status">Updating…</span>
                ) : (
                  <div className="software-update-actions">
                    {/* A machine that can no longer save lists a skipped Chariox too, so skipping it is not offered. */}
                    {charioxLine.entry.availableVersion && !notSaving ? <UpdateRowMenu line={charioxLine} onSkip={() => skip(charioxLine)} /> : null}
                    {charioxHasPrimary && ownMachinesCount > 1 ? (
                      <button
                        type="button"
                        className="apply-to-all-machines software-update-inline-all"
                        data-action="update-component-all-machines"
                        disabled={charioxAllMachines.length === 0}
                        onClick={() => apply(charioxAllMachines)}
                      >
                        Update on all machines
                      </button>
                    ) : null}
                    {charioxHasPrimary ? (
                      <ActionButton
                        kind="inverted"
                        data-action={charioxFailure ? "retry-component-update" : "update-component"}
                        aria-label={charioxFailure ? "Update Chariox again" : "Update Chariox"}
                        onClick={() => apply([charioxLine])}
                      >
                        {charioxFailure ? "Retry" : "Update"}
                      </ActionButton>
                    ) : charioxManualInstruction ? (
                      <CopyManualCommandButton command={charioxManualInstruction} name="Chariox" className="button-secondary" />
                    ) : null}
                  </div>
                )}
              </div>
              {charioxFailure ? (
                <span role="status" className="software-update-error" data-update-failure={charioxLine.entry.installId}>{charioxFailure}</span>
              ) : charioxManual ? (
                <p className="software-update-note">{manualUpdateDetail(charioxLine.entry)}</p>
              ) : (
                <p className="software-update-note">The machine restarts Chariox; running agents continue.</p>
              )}
            </section>
          ) : null}

          {olderThanPage && !charioxLine ? (
            <div className="settings-kernels">
              <SettingsRow
                label="Update needed"
                detail={olderMachineCannotUpdateHere}
                className="software-update-row settings-row-wraps"
                data-older-machine-update="true"
              />
            </div>
          ) : notSaving && machineReported && !charioxLine ? (
            <div className="settings-kernels">
              <SettingsRow label={noNewerChariox} className="software-update-row" data-update-empty />
            </div>
          ) : null}

          {providerLines.length > 0 ? (
            <>
              <h3 className="choice-section-label device-settings-section">Providers</h3>
              <div className="settings-kernels" aria-label="Providers">
                <SettingsRow
                  label={countSummary(providerAutoWaiting.length, providerManualWaiting.length, providerApplying)}
                  action={providerLines.some(line => updatable(line.entry)) ? (
                    <div className="software-update-actions">
                      {ownMachinesCount > 1 ? (
                        <button
                          type="button"
                          className="apply-to-all-machines software-update-inline-all"
                          data-action="update-all-machines"
                          disabled={providerAllMachinesWaiting.length === 0}
                          onClick={() => apply(providerAllMachinesWaiting)}
                        >
                          Update all machines
                        </button>
                      ) : null}
                      <button
                        type="button"
                        className={charioxHasPrimary ? "button-secondary" : "button-inverted"}
                        data-action="update-all-components"
                        disabled={providerAutoWaiting.length === 0}
                        onClick={() => apply(providerAutoWaiting)}
                      >
                        <Icon name="download" />
                        <span>Update all</span>
                      </button>
                    </div>
                  ) : undefined}
                  className="settings-kernel-management-row software-update-row software-update-summary"
                  data-update-summary
                />
                {providerLines.map(providerRow)}
              </div>
            </>
          ) : null}
        </>
      )}
    </div>
  )
})
