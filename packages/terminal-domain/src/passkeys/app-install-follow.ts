// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded App install follower and post-approval account/outcome helpers (L2):
// polls an approved App install to completion, raises an update's accounts,
// and runs any optional post-install hook (such as voice-provider binding) without putting
// install-follow code or failure-reason prose in the cold initial bundle.
import { appInstallFailureReason } from "./app-install-failure.js"
import { appInstallDisplayName } from "./app-install.js"
import type { KernelLink } from "../platform/kernel-link.js"
import type { AppAccountBinding, AppInstallAccount, AppInstallOperation, AppInstallPrompt } from "./app-install.js"

export { appInstallFailureReason }

const record = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)
const text = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0
const safetyOrder = ["read", "write", "destructive"] as const
const verb: Readonly<Record<AppInstallOperation, string>> = { install: "Install", update: "Update", reinstall: "Reinstall" }
const origin = (url: string): string => { try { return new URL(url).host } catch { return url } }

export const getAppInstallOperationRequest = (requestId: string) => ({ GetAppInstallOperation: { request_id: requestId } })

export const grantAppAccountRequest = (installationId: string, account: string, credential: string, vaultCredentialId: string, allow: AppInstallAccount["allow"]) => ({
  GrantAppAccount: { installation_id: installationId, account, credential, vault_credential_id: vaultCredentialId, allow },
})

export const listAppAccountsRequest = (installationId: string) => ({ ListAppAccounts: { installation_id: installationId } })

export const controlAppWorkerRequest = (installationId: string, action: "start" | "stop" | "restart") => ({
  ControlAppWorker: { installation_id: installationId, action },
})

/** What `ListAppAccounts` said about an update's raise: the accounts to raise (possibly none), or that the answer was not the installation's list. */
export type RaiseRead =
  | { readonly state: "listed"; readonly raised: readonly AppAccountBinding[] }
  | { readonly state: "unreadable"; /** The kernel was busy or could not read its store: asking again can succeed. */ readonly retryable: boolean }

/** The kernel refuses with these when it cannot answer now; any other refusal repeats. */
const transientRefusals: ReadonlySet<unknown> = new Set(["busy", "storage_unavailable"])

/**
 * What an update that raised the App's highest route class asks of the owner's accounts: every account that may do less than
 * its credential's routes now need, on the same Vault entry. Approving the update is the one click that allows it.
 * An answer that is not the installation's account list is `unreadable`, never "nothing to raise".
 */
export function readRaisedAccountBindings(response: unknown, installationId: string): RaiseRead {
  const listed = record(response) && record(response["AppAccounts"]) ? response["AppAccounts"] : null
  if (!listed || listed["installation_id"] !== installationId || !Array.isArray(listed["accounts"]) || !Array.isArray(listed["credentials"])) {
    const refused = record(response) && record(response["AppRequestFailed"]) ? response["AppRequestFailed"] : null
    return { state: "unreadable", retryable: refused === null || transientRefusals.has(refused["code"]) }
  }
  const raised: AppAccountBinding[] = []
  for (const account of listed["accounts"]) {
    if (!record(account) || !text(account["account"]) || !text(account["credential"]) || !text(account["vault_credential_id"])) continue
    const needed = listed["credentials"].find(credential => record(credential) && credential["credential"] === account["credential"])
    if (!record(needed) || !text(needed["origin"])) continue
    const wanted = safetyOrder.indexOf(needed["safety"] as never)
    if (wanted > safetyOrder.indexOf(account["allow"] as never)) raised.push({ credential: account["credential"], host: origin(needed["origin"]), allow: safetyOrder[wanted]!, account: account["account"], vaultEntry: account["vault_credential_id"] })
  }
  return { state: "listed", raised }
}

/** Why no account was raised after an update because the kernel's account list could not be read, in a sentence the owner can act on. */
export const appAccountsUnreadReason = (): string =>
  "The App is updated, but the machine's accounts could not be checked, so none was raised to what the new release needs and it may be refused changes. Raise each account with /app account grant, or check that the machine is reachable."

/** Why an account the update should have raised was not, in a sentence the owner can act on. */
export const appAccountRaiseFailureReason = (binding: AppAccountBinding): string =>
  `The App is updated, but the account "${binding.account}" still cannot make changes at ${binding.host}: it was not raised to "${binding.allow}". Raise it with /app account grant.`

/** Whether a `GrantAppAccount` answer lists the binding the owner asked for; the kernel refuses with a resolved `AppRequestFailed`, which is not a grant. */
export function appAccountGranted(response: unknown, installationId: string, binding: AppAccountBinding): boolean {
  const listed = record(response) && record(response["AppAccounts"]) ? response["AppAccounts"] : null
  if (!listed || listed["installation_id"] !== installationId || !Array.isArray(listed["accounts"])) return false
  return listed["accounts"].some(account => record(account) && account["account"] === binding.account && account["credential"] === binding.credential && account["vault_credential_id"] === binding.vaultEntry && account["allow"] === binding.allow)
}

export type AppInstallProgress = { readonly state: "running" } | { readonly state: "done"; readonly installationId: string | null } | { readonly state: "failed"; readonly code: string | null }

/** Where the operation stands in a `GetAppInstallOperation` answer; anything unreadable is still running. */
export function readAppInstallOperation(response: unknown, requestId: string): AppInstallProgress {
  const operation = record(response) && record(response["AppInstallOperationStatus"]) ? response["AppInstallOperationStatus"]["operation"] : null
  if (!record(operation) || operation["request_id"] !== requestId) return { state: "running" }
  if (operation["phase"] === "failed") return { state: "failed", code: text(operation["failure"]) ? operation["failure"] : null }
  if (operation["phase"] === "cancelled") return { state: "done", installationId: null }
  return operation["phase"] === "committed" ? { state: "done", installationId: text(operation["installation_id"]) ? operation["installation_id"] : null } : { state: "running" }
}

/** An approved install is read every second; one that has not ended after this many reads is left to the kernel. */
const installPollLimit = 900
/** An install card that went away because another client answered it is watched for a shorter time: only to tell this client if the App did not start. */
const watchedInstallPollLimit = 120
/** An update's account list that could not be read is asked again after each of these waits before the owner is told. */
const raiseReadDelaysMs = [1_000, 2_000, 4_000] as const

export type AfterAppInstallStep = (
  link: KernelLink,
  installationId: string,
) => Promise<{ readonly keySuffix: string; readonly reason: string } | null>

export interface FollowAppInstallParams {
  readonly link: KernelLink
  readonly key: string
  readonly install: AppInstallPrompt
  readonly displayName?: string | undefined
  readonly afterInstall?: AfterAppInstallStep | undefined
  readonly answeredHere: boolean
  readonly schedule: (run: () => void, delayMs: number) => () => void
  readonly isEnded: () => boolean
  readonly setCancelNext: (cancel: () => void) => void
  readonly onFinish: () => void
  readonly onFailure: (failure: { readonly requestId: string; readonly heading: string; readonly reason: string }) => void
  readonly onFailedCode: (requestId: string, code: string | null) => void
  readonly toldFailures: Set<string>
}

export function runAppInstallFollow(params: FollowAppInstallParams): void {
  const {
    link,
    key,
    install,
    afterInstall,
    answeredHere,
    schedule,
    isEnded,
    setCancelNext,
    onFinish,
    onFailure,
    onFailedCode,
    toldFailures,
  } = params
  const pollLimit = answeredHere ? installPollLimit : watchedInstallPollLimit
  const displayName = appInstallDisplayName(install.review, params.displayName)
  const heading = displayName ? `${verb[install.operation]} ${displayName}` : verb[install.operation]
  const addFailure = (requestId: string, reason: string) => onFailure({ requestId, heading, reason })

  const readRaised = async (installationId: string): Promise<RaiseRead | null> => {
    for (let attempt = 0; ; attempt++) {
      const raise = await link
        .send(listAppAccountsRequest(installationId))
        .then(
          answer => readRaisedAccountBindings(answer, installationId),
          (): RaiseRead => ({ state: "unreadable", retryable: true }),
        )
      if (isEnded()) return null
      const delay = raiseReadDelaysMs[attempt]
      if (raise.state === "listed" || !raise.retryable || delay === undefined) return raise
      await new Promise<void>(resolve => { setCancelNext(schedule(resolve, delay)) })
      if (isEnded()) return null
    }
  }

  // A read that fails stays silent and is repeated: the install itself does not depend on this page.
  const read = async (reads: number): Promise<void> => {
    const progress = await link
      .send(getAppInstallOperationRequest(install.requestId))
      .then(
        answer => readAppInstallOperation(answer, install.requestId),
        () => ({ state: "running" as const }),
      )
    if (isEnded()) return
    if (progress.state === "failed") {
      if (!toldFailures.has(key)) {
        toldFailures.add(key)
        onFailedCode(install.requestId, progress.code)
        addFailure(key, appInstallFailureReason(progress.code))
      }
      onFinish()
      return
    }
    if (progress.state === "done") {
      // The client that answered the card raises an update's accounts; this one only learns that the App started.
      if (!answeredHere) { onFinish(); return }
      // An update that raised the App's highest route class asks once, on its own card, to raise the owner's accounts to it.
      if (install.operation === "update" && progress.installationId) {
        const installationId = progress.installationId
        const raise = await readRaised(installationId)
        if (!raise) return
        // An account list that cannot be read is not "nothing to raise": the owner is told, once the retries are spent.
        if (raise.state === "unreadable") addFailure(`${key}:accounts`, appAccountsUnreadReason())
        else for (const binding of raise.raised) {
          const refused = () => addFailure(`${key}:${binding.account}`, appAccountRaiseFailureReason(binding))
          await link
            .send(grantAppAccountRequest(installationId, binding.account, binding.credential, binding.vaultEntry, binding.allow))
            .then(answer => { if (!appAccountGranted(answer, installationId, binding)) refused() }, refused)
        }
      }
      if (progress.installationId && afterInstall) {
        const failed = await afterInstall(link, progress.installationId)
        if (isEnded()) return
        if (failed) addFailure(`${key}:${failed.keySuffix}`, failed.reason)
      }
      onFinish()
      return
    }
    if (reads + 1 >= pollLimit) { onFinish(); return }
    setCancelNext(schedule(() => { void read(reads + 1) }, 1_000))
  }
  void read(0)
}
