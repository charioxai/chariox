import { handleLinkedKernelSlashCommand, isLinkedKernelCommand, type LinkedKernelCommandHandlerDeps } from "./linked-kernel-command-handlers.js"
import { sudoWindowLine } from "./sudo-window-line.js"
import type { RuntimeSession } from "./cli-types.js"
import type { ParsedSlashCommand } from "./commands.js"
import {
  formatKernelHealth,
  formatKernelRemoteRuntimeHealth,
  kernelHealthIssueCount,
  kernelRemoteRuntimeIssueCount,
  kernelRemoteRuntimeReadiness,
  type DaemonHealthProjection,
} from "@chariox/kernel-client"

export {
  formatKernelHealth,
  formatKernelRemoteRuntimeHealth,
  kernelHealthIssueCount,
  kernelRemoteRuntimeIssueCount,
  kernelRemoteRuntimeReadiness,
}

type FooterTone = "info" | "error"

export type KernelCommandHandlerDeps = LinkedKernelCommandHandlerDeps & {
  isAttached: () => boolean
  sessionState: () => RuntimeSession
  flashFooter: (message: string, tone: FooterTone) => void
  deleteKernel?: () => Promise<{ kernelId: string; deletedSessions: RuntimeSession[] }>
  getDaemonHealth?: () => Promise<DaemonHealthProjection>
  getContextTransferStatus?: (contextId: string) => Promise<import("@chariox/kernel-client/ipc-managed-context-requests").ManagedContextTransferStatus>
  listKernelAccessGrants?: () => Promise<{
    grants: import("@chariox/kernel-client/kernel-types").KernelAccessGrant[]
    sudo_turns?: import("@chariox/kernel-client/kernel-types").KernelSudoTurn[]
    durable_identities?: import("@chariox/kernel-client/kernel-types").DurableKernelAccessIdentity[]
  }>
  revokeKernelAccessGrant?: (grantId: string | null) => Promise<number>
  /** The attached session's live sudo windows (kernel snapshot). */
  sudoWindows?: () => import("@chariox/kernel-client/kernel-types").KernelSudoTurn[]
  extendKernelSudo?: (entryId: string, revision: number) => Promise<import("@chariox/kernel-client/kernel-types").KernelSudoTurn>
  exportDebugBundle?: (sessionId: string, label: string | null) => Promise<{
    bundleDir: string
    recordCount: number
    limit: number
  }>
  appendNotice: (message: string) => void
  transitionToNoSession: (message: string) => void
}

export async function handleKernelSlashCommand(
  deps: KernelCommandHandlerDeps,
  command: Extract<ParsedSlashCommand, { kind: "kernel" }>,
): Promise<void> {
  const [subcommand, ...args] = command.args
  if (subcommand === "sudo") {
    await handleSudoWindowCommand(deps, args)
    return
  }
  if (isLinkedKernelCommand(command.args)) {
    await handleLinkedKernelSlashCommand(deps, command.args)
    return
  }
  // MP-08/MP-11 BY-05: project the same kernel-owned outcome as Web.
  if (subcommand === "copy-status") {
    if (args.length !== 1 || !deps.getContextTransferStatus) {
      deps.flashFooter("usage: /kernel copy-status <context-id>", "error")
      return
    }
    const status = await deps.getContextTransferStatus(args[0]!)
    const message = status.failureMessage || `Copy ${status.contextId}: ${status.phase}`
    deps.appendNotice(message)
    deps.flashFooter(message, status.phase === "failed" ? "error" : "info")
    return
  }
  if (subcommand === "access") {
    if (args[0] === "list" && args.length === 1 && deps.listKernelAccessGrants) {
      const listed = await deps.listKernelAccessGrants()
      const grants = Array.isArray(listed?.grants) ? listed.grants : []
      const sudo_turns = Array.isArray(listed?.sudo_turns) ? listed.sudo_turns : []
      const durable_identities = Array.isArray(listed?.durable_identities) ? listed.durable_identities : []
      const covered = (g: typeof grants[number]) => Array.isArray(g.covered) && g.covered.length ? `, covering ${g.covered.map((p) => `${JSON.stringify(p.executable)} (pid ${p.pid})`).join(", ")}` : ""
      // The kernel gives the shell of the owner's own terminal a grant of its own (id `shell-…`); it ends with that shell.
      const lines = grants.map((g) => g.grant_id.startsWith("shell-")
        ? `${g.grant_id}: your own terminal shell ${JSON.stringify(g.holder_executable)} (pid ${g.holder_pid}), local kernel, until that shell exits${covered(g)}`
        : g.holder_pid === 0
        ? `${g.grant_id}: ${JSON.stringify(g.holder_executable)}, accepted on another machine. Revoke: /kernel access revoke ${g.grant_id}`
        : `${g.grant_id}: ${JSON.stringify(g.holder_executable)} (pid ${g.holder_pid}), local kernel, ${g.durable_identity_id ? `durable (${g.durable_identity_id}), until revoked` : g.term === "until_holder_exits" ? "until the agent exits" : `expires ${formatSafeIsoTimestamp(g.expires_at_ms)}`}${covered(g)}`)
      lines.push(...durable_identities.map((d) => `${d.identity_id}: durable re-attach for ${JSON.stringify(d.holder_executable)}${d.holder_harness ? ` (${d.holder_harness})` : ""}, approved ${formatSafeIsoTimestamp(d.approved_at_ms)}. Revoke: /kernel access revoke ${d.identity_id}`))
      lines.push(...sudo_turns.map((t) => `${t.entry_id}: sudo ${t.expires_at_ms ? `window until ${formatSafeIsoTimestamp(t.expires_at_ms)}` : "pending authorization"}, agent ${t.agent_id}, session ${t.session_id}. Revoke: /kernel access revoke ${t.entry_id}`))
      deps.appendNotice(lines.join("\n") || "No external grants or sudo windows.")
      deps.flashFooter(`${grants.length} external grants, ${durable_identities.length} durable identities, ${sudo_turns.length} sudo windows`, "info")
    } else if (args[0] === "revoke" && args.length === 2 && deps.revokeKernelAccessGrant) {
      const count = await deps.revokeKernelAccessGrant(args[1] === "all" ? null : args[1]!)
      deps.flashFooter(`Revoked ${count} access authorizations`, "info")
    } else {
      deps.flashFooter("usage: /kernel access list | /kernel access revoke <id|all>", "error")
    }
    return
  }
  if (subcommand === "health" || subcommand === "status" || subcommand === "remote-runtime" || subcommand === "runtime") {
    if (!deps.getDaemonHealth) {
      deps.flashFooter("kernel health is unavailable in this build", "error")
      return
    }
    if (args.length > 0) {
      deps.flashFooter("usage: /kernel health | /kernel remote-runtime", "error")
      return
    }
    const health = await deps.getDaemonHealth()
    const remoteRuntime = subcommand === "remote-runtime" || subcommand === "runtime"
    const remoteReadiness = remoteRuntime ? kernelRemoteRuntimeReadiness(health) : null
    const issueCount = remoteReadiness?.attentionCount ?? kernelHealthIssueCount(health)
    deps.appendNotice(remoteRuntime ? formatKernelRemoteRuntimeHealth(health) : formatKernelHealth(health))
    const label = remoteRuntime ? "remote runtime" : "kernel health"
    const footerMessage = remoteReadiness
      ? remoteReadiness.state === "ok"
        ? `${label}: ok`
        : remoteReadiness.state === "degraded"
          ? `${label}: degraded (${remoteReadiness.attentionCount} attention)`
          : `${label}: ${remoteReadiness.issueCount} issue${remoteReadiness.issueCount === 1 ? "" : "s"}`
      : issueCount === 0
        ? `${label}: ok`
        : `${label}: ${issueCount} issue${issueCount === 1 ? "" : "s"}`
    deps.flashFooter(
      footerMessage,
      issueCount === 0 ? "info" : "error",
    )
    return
  }
  if (subcommand === "debug-bundle") {
    if (!deps.exportDebugBundle) {
      deps.flashFooter("kernel debug bundle export is unavailable in this build", "error")
      return
    }
    if (!deps.isAttached()) {
      deps.flashFooter("attach to a session before exporting a debug bundle", "error")
      return
    }
    if (args.length > 1) {
      deps.flashFooter("usage: /kernel debug-bundle [label]", "error")
      return
    }
    const session = deps.sessionState()
    const bundle = await deps.exportDebugBundle(session.id, args[0] ?? null)
    deps.appendNotice([
      `debug bundle: ${bundle.bundleDir}`,
      "location: kernel machine",
      `session: ${session.id}`,
      `records: ${bundle.recordCount}/${bundle.limit}`,
      "contents: manifest.json, logs.ndjson",
    ].join("\n"))
    deps.flashFooter(`debug bundle exported: ${bundle.recordCount} records`, "info")
    return
  }
  if (subcommand === "delete") {
    if (!deps.deleteKernel) {
      deps.flashFooter("kernel delete is unavailable in this build", "error")
      return
    }
    if (args.length > 0) {
      deps.flashFooter("usage: /kernel delete", "error")
      return
    }
    const deleted = await deps.deleteKernel()
    const deletedSessions = Array.isArray(deleted?.deletedSessions) ? deleted.deletedSessions : []
    if (deps.isAttached() && deletedSessions.some((session) => session.id === deps.sessionState().id)) {
      deps.transitionToNoSession(`Kernel ${deleted.kernelId} was deleted.`)
      return
    }
    deps.flashFooter(`deleted kernel ${deleted.kernelId} (${deletedSessions.length} session${deletedSessions.length === 1 ? "" : "s"})`, "info")
    return
  }
  deps.flashFooter("usage: /kernel copy-status <context-id> | /kernel access list | /kernel access revoke <id|all> | /kernel health | /kernel remote-runtime | /kernel debug-bundle [label] | /kernel delete", "error")
}

function formatSafeIsoTimestamp(timestampMs: number | null | undefined): string {
  if (typeof timestampMs !== "number" || !Number.isFinite(timestampMs)) return "unknown-time"
  const date = new Date(timestampMs)
  return Number.isNaN(date.getTime()) ? "unknown-time" : date.toISOString()
}

/** `/sudo status|extend|revoke [sudo:<id>]`: the same controls as the band. */
async function handleSudoWindowCommand(deps: KernelCommandHandlerDeps, args: string[]): Promise<void> {
  const [action, id, ...extra] = args
  const rawWindows = deps.sudoWindows?.()
  const windows = Array.isArray(rawWindows) ? rawWindows : []
  if (action === "status" && id === undefined) {
    const now = Date.now()
    deps.appendNotice(windows.map((window) => sudoWindowLine(window, now)).join("\n") || "No live sudo windows in this session.")
    return
  }
  if ((action !== "revoke" && action !== "extend") || extra.length > 0) {
    deps.flashFooter("usage: /sudo status | /sudo extend [sudo:<id>] | /sudo revoke [sudo:<id>]", "error")
    return
  }
  const window = id ? windows.find((candidate) => candidate.entry_id === id) : windows.length === 1 ? windows[0] : undefined
  if (!window) {
    deps.flashFooter(windows.length ? "several sudo windows are live: name one, e.g. /sudo extend sudo:<id>" : "no live sudo window in this session", "error")
    return
  }
  if (action === "revoke" && deps.revokeKernelAccessGrant) {
    await deps.revokeKernelAccessGrant(window.entry_id)
    deps.flashFooter(`Revoked sudo window ${window.entry_id}`, "info")
  } else if (action === "extend" && deps.extendKernelSudo) {
    deps.flashFooter("Extend: enter your passkey in the popup (F8) and choose 1-8 hours", "info")
    const extended = await deps.extendKernelSudo(window.entry_id, window.revision ?? 0)
    deps.appendNotice(`Sudo window ${extended.entry_id} extended: ${sudoWindowLine(extended, Date.now())}`)
  }
}
