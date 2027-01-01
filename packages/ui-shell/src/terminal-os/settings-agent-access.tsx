// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { memo } from "react"
import {
  providerFamilyName,
  type KernelAccessGrantsService,
  type KernelId,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { useAgentAccess, type DisplayedAgentAccessGrant } from "./data/use-agent-access.js"
import { formatLocaleShortTime } from "./locale-format.js"
import { useProviderRegistry } from "./use-provider-registry.js"

const CONTROL_OR_BIDI = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/g

/** Extracts a safe display basename from an OS executable path without showing directory paths or bidi controls. */
function programName(executable: string): string {
  return shown(executable.split(/[\\/]/).filter(Boolean).pop() ?? executable)
}

function shown(name: string): string {
  return name.replace(CONTROL_OR_BIDI, "").trim() || "External program"
}

/** The owner accepted it on another of their machines; it did something on this one. */
const isOnAnotherMachine = (grant: DisplayedAgentAccessGrant): boolean => grant.holderPid === 0

function holderName(grant: DisplayedAgentAccessGrant): string {
  if (isOnAnotherMachine(grant)) return shown(grant.holderExecutable)
  return grant.holderHarness ? providerFamilyName(grant.holderHarness) : programName(grant.holderExecutable)
}

function grantEnds(grant: DisplayedAgentAccessGrant): string {
  if (grant.term === "until_holder_exits") return "until the agent exits"
  if (grant.expiresAtMs !== null) {
    return `expires ${formatLocaleShortTime(grant.expiresAtMs)}`
  }
  return "active"
}

export const SettingsAgentAccess = memo(function SettingsAgentAccess({ kernels, access, pollMs }: {
  readonly kernels: readonly OutlineKernel[]
  readonly access: KernelAccessGrantsService
  readonly pollMs?: number
}) {
  useProviderRegistry()
  const { visible, loaded, stale, showKernelName, grants, busyKeys, readFailure, revokeFailure, holdReorder, revoke } = useAgentAccess(kernels, access, pollMs)

  if (!visible) return null

  const countsByKernel = new Map<KernelId, { readonly name: string; readonly count: number }>()
  for (const grant of grants) {
    const existing = countsByKernel.get(grant.kernelId)
    countsByKernel.set(grant.kernelId, { name: grant.kernelName, count: (existing?.count ?? 0) + 1 })
  }

  return (
    <section
      className="settings-terminal-inventory"
      aria-label="External agent access"
      data-agent-access
      onPointerDown={() => holdReorder(true)}
      onPointerUp={() => holdReorder(false)}
      onPointerCancel={() => holdReorder(false)}
    >
      <h3 className="settings-window-section">External agent access</h3>
      {stale ? <p className="settings-accounts-note" data-agent-access-stale="true">Offline — showing last known external agent access.</p> : null}
      {readFailure && !stale ? <p className="settings-accounts-note" role="status" data-agent-access-error="true">{readFailure}</p> : null}
      {!loaded && !readFailure ? <p role="status" data-agent-access-loading data-deferred-loading="true">Loading external agent access…</p> : null}
      {loaded && !readFailure && grants.length === 0
        ? <p data-agent-access-empty>No external agent holds access.</p>
        : null}
      {grants.map(grant => {
        const name = holderName(grant)
        const rowKey = `${grant.kernelId}:${grant.grantId}`
        const isBusy = busyKeys.has(rowKey) || busyKeys.has(`${grant.kernelId}:*`)
        return (
          <div
            key={rowKey}
            className="settings-terminal-management-row"
            data-agent-access-grant={grant.grantId}
            data-agent-access-kernel={grant.kernelId}
          >
            <span className="kernel-choice-name">
              <span>{name}</span>
              <small>
                {showKernelName ? `${grant.kernelName} · ` : null}
                {isOnAnotherMachine(grant) ? "accepted on another machine" : `pid ${grant.holderPid} · ${grantEnds(grant)}`}
                {grant.covered.map(process => (
                  <span key={`${process.pid}:${process.start}`} data-agent-access-covered={`${process.pid}:${process.start}`}>
                    {` · covering ${programName(process.executable)} (pid ${process.pid})`}
                  </span>
                ))}
              </small>
            </span>
            <ActionButton
              kind="danger"
              disabled={isBusy}
              data-agent-access-revoke
              aria-label={`Revoke ${name} on ${grant.kernelName}`}
              onClick={() => { void revoke(grant.kernelId, grant.grantId, name) }}
            >
              Revoke
            </ActionButton>
          </div>
        )
      })}
      {[...countsByKernel.entries()].filter(([, info]) => info.count > 1).map(([kernelId, info]) => (
        <div key={`revoke-all:${kernelId}`} className="settings-terminal-management-row">
          <span className="kernel-choice-name">
            <small>{showKernelName ? `End all external agent access on ${info.name}` : "End all external agent access"}</small>
          </span>
          <ActionButton
            kind="danger"
            disabled={busyKeys.has(`${kernelId}:*`)}
            data-agent-access-revoke-all={kernelId}
            aria-label={showKernelName ? `Revoke all on ${info.name}` : "Revoke all"}
            onClick={() => { void revoke(kernelId, null, showKernelName ? `all grants on ${info.name}` : "all grants") }}
          >
            Revoke all
          </ActionButton>
        </div>
      ))}
      {revokeFailure ? <p role="status">{revokeFailure}</p> : null}
    </section>
  )
})
