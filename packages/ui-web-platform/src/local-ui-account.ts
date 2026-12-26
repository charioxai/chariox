// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Cloud account of the device whose kernel serves this page: the kernel's own device sign-in, started, followed and
// ended from the page. The kernel keeps the account and names the Cloud; the page only holds the running sign-in.
import {
  cloudRelayStatusRequest, connectCloudRelayRequest, logoutCloudRelayRequest, pollCloudRelayLoginRequest, startCloudRelayLoginRequest,
} from "@chariox/kernel-client/ipc-relay-control-requests"
import type { CloudRelayLoginPoll, CloudRelayLoginStart, CloudRelayProfile } from "@chariox/kernel-client/kernel-types"
import { createStore, type Store } from "@chariox/terminal-domain"
import { localUiAccountJoin, type LocalUiAccountJoin } from "./local-ui-account-join.js"

export type LocalUiAccountState =
  | { readonly phase: "checking" | "starting" | "signing-out" | "finished" }
  /** `problem`: why the last sign-in ended without an account. */
  | { readonly phase: "signed-out"; readonly problem?: string }
  | { readonly phase: "waiting"; readonly code: string; readonly url: string }
  /** `problem`: why the last sign-out did not happen. */
  | { readonly phase: "signed-in"; readonly email: string; readonly problem?: string }

export interface LocalUiAccount {
  readonly state: Pick<Store<LocalUiAccountState>, "get" | "subscribe">
  /** Asks the kernel which account is linked, as soon as it can be reached. */
  read(): Promise<void>
  /** `bringAlong`: what other accounts have on this device is offered to the new one afterwards. */
  signIn(bringAlong?: boolean): Promise<void>
  cancel(): void
  signOut(): Promise<void>
  /** What other accounts have on this device. */
  readonly others: LocalUiAccountJoin
}

// Once an account is linked, a page opened before is refused everything; one opened after may only not sign in a second time.
const alreadyLinked = (error: unknown) => error instanceof Error && /already linked to an account|cannot perform `use this kernel outside a room`/.test(error.message)

export function localUiAccount(deps: {
  /** The Cloud this device signs in to, as its kernel names it. */
  readonly cloudOrigin: string
  /** A request to this device's own kernel. */
  readonly request: (request: Record<string, unknown>) => Promise<unknown>
  /** Resolves once the link to that kernel is up, however long that takes. */
  readonly linkUp: () => Promise<void>
  /** The same for something the person asked for: rejects with the words to show when the kernel is out of reach. */
  readonly ready: () => Promise<void>
  /**
   * The account changed: opens the page, and every other open one, anew. A connection keeps the identity it was opened with, so an
   * account counts from the next one, and a page that stayed would keep its connections to the account's other machines.
   */
  readonly changed: (account: "signed-in" | "signed-out", bringAlong: boolean) => void
  /** Whether the sign-in that opened this page was to bring everything along. */
  readonly bringAlong?: boolean
  readonly now?: () => number
  readonly wait?: (ms: number) => Promise<void>
}): LocalUiAccount {
  const now = deps.now ?? Date.now
  const wait = deps.wait ?? (ms => new Promise<void>(resolve => { setTimeout(resolve, ms) }))
  const state = createStore<LocalUiAccountState>({ phase: "checking" })
  const set = (next: LocalUiAccountState) => state.update(() => next)
  // Counts up when a sign-in starts or ends, so an older one's late answers change nothing.
  let attempt = 0
  let bringAlong = false
  const others = localUiAccountJoin({ request: deps.request, linkUp: deps.linkUp, bringAlong: deps.bringAlong ?? false, wait })
  const finish = (account: "signed-in" | "signed-out") => { attempt++; set({ phase: "finished" }); deps.changed(account, account === "signed-in" && bringAlong) }
  const answer = async <T>(request: Record<string, unknown>, variant: string): Promise<T> => {
    const response = await deps.request(request) as Record<string, T> | null
    const value = response?.[variant]
    if (!value) throw new Error(`unexpected answer: expected ${variant}`)
    return value
  }

  const follow = async (mine: number, login: CloudRelayLoginStart) => {
    const expires = Date.parse(login.expires_at)
    let seconds = login.interval_seconds
    while (attempt === mine) {
      await wait(Math.max(1, Number.isFinite(seconds) ? seconds : 5) * 1000)
      if (attempt !== mine) return
      let status: CloudRelayLoginPoll["status"] = "authorization_pending"
      try {
        const { result } = await answer<{ result: CloudRelayLoginPoll }>(pollCloudRelayLoginRequest(deps.cloudOrigin, login.device_code, true), "CloudRelayLoginPolled")
        status = result.status
        seconds = result.interval_seconds ?? seconds
      } catch (error) {
        // The approval's own answer can get lost with the connection; the kernel then has the account already.
        if (alreadyLinked(error)) status = "approved"
      }
      if (attempt !== mine) return
      if (status === "approved") return finish("signed-in")
      if (status === "access_denied") { attempt++; set({ phase: "signed-out", problem: "The sign-in was denied." }) }
      else if (status === "expired_token" || now() >= expires) { attempt++; set({ phase: "signed-out", problem: "The code expired. Connect again to get a new one." }) }
    }
  }

  return {
    state,
    others,
    async read() {
      const mine = attempt
      try { await deps.linkUp() } catch { return }
      let profile: CloudRelayProfile | null = null
      // A kernel without an account refuses the question.
      try { profile = (await answer<{ profile?: CloudRelayProfile | null }>(cloudRelayStatusRequest(), "CloudRelayStatus")).profile ?? null } catch { /* no account */ }
      if (attempt !== mine || state.get().phase !== "checking") return
      set(profile ? { phase: "signed-in", email: profile.email } : { phase: "signed-out" })
      void others.look()
      // The kernel connects by itself after an approval; asking once more finishes a first connection that failed.
      if (profile && profile.token_expires_at_ms == null) await deps.request(connectCloudRelayRequest()).catch(() => {})
    },
    async signIn(bringEverythingAlong = false) {
      if (state.get().phase !== "signed-out") return
      bringAlong = bringEverythingAlong
      const mine = ++attempt
      set({ phase: "starting" })
      try { await deps.ready() } catch (error) {
        if (attempt !== mine) return
        attempt++
        return set({ phase: "signed-out", problem: error instanceof Error ? error.message : String(error) })
      }
      if (attempt !== mine) return
      try {
        const { login } = await answer<{ login: CloudRelayLoginStart }>(startCloudRelayLoginRequest(deps.cloudOrigin, {}), "CloudRelayLoginStarted")
        if (attempt !== mine) return
        const url = new URL(login.verification_url)
        if (url.protocol !== "https:" && url.hostname !== "127.0.0.1") throw new Error("the approval page is not a web address")
        set({ phase: "waiting", code: login.user_code, url: url.href })
        void follow(mine, login)
      } catch (error) {
        if (attempt !== mine) return
        if (alreadyLinked(error)) return finish("signed-in")
        console.error("[account] sign-in did not start", error)
        attempt++
        set({ phase: "signed-out", problem: "Chariox Cloud could not be reached. Check the connection and try again." })
      }
    },
    cancel() {
      if (state.get().phase !== "starting" && state.get().phase !== "waiting") return
      attempt++
      set({ phase: "signed-out" })
    },
    async signOut() {
      const before = state.get()
      if (before.phase !== "signed-in") return
      set({ phase: "signing-out" })
      try {
        const response = await deps.request(logoutCloudRelayRequest())
        if ((response as unknown) !== "CloudRelayLoggedOut") throw new Error("unexpected answer: expected CloudRelayLoggedOut")
        finish("signed-out")
      } catch (error) {
        console.error("[account] sign-out did not finish", error)
        set({ phase: "signed-in", email: before.email, problem: "The sign-out did not go through. You are still signed in, and everything on this device keeps working." })
      }
    },
  }
}
