// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The other accounts that have something on the device whose kernel serves this page, and bringing them to the signed-in one
// (row 1900). The kernel counts, asks the Cloud for approvals and carries it out at a restart; the page shows and asks.
import {
  approveAccountRequest, checkAccountApprovalsRequest, joinAccountsRequest, lookAtAccountsRequest,
  type AccountJoinApp, type AccountJoinLine, type AccountJoinOutcome, type AccountJoinRequest, type AccountJoinView,
} from "@chariox/kernel-client/account-join"
import { createStore, RelayAccessEndedError, type Store } from "@chariox/terminal-domain"

export interface LocalUiAccountJoinState {
  /** Null until the kernel has answered; a kernel older than Local 1085 never does. */
  readonly view: AccountJoinView | null
  readonly open: boolean
  readonly joining: boolean
  /** Accounts whose code is being asked for. */
  readonly asking: readonly string[]
  /** Per account: why it could not be approved. */
  readonly problems: Readonly<Record<string, string>>
  /** App to the account whose copy the person wants to go on. */
  readonly choices: Readonly<Record<string, string>>
  /** Why nothing was changed. */
  readonly problem?: string
  /** The page was not let back in after the restart, so the outcome must be checked by opening Chariox again. */
  readonly disconnected?: string
  /** What the join ordered on this page came to. */
  readonly result?: AccountJoinOutcome
}

export interface LocalUiAccountJoin {
  readonly state: Pick<Store<LocalUiAccountJoinState>, "get" | "subscribe">
  look(): Promise<void>
  open(): void
  close(): void
  approve(account: string): Promise<void>
  choose(app: string, account: string): void
  /** Brings every approved account to the signed-in one. */
  join(): Promise<void>
}

export const hasThings = (line: AccountJoinLine) => line.rooms + line.agents + line.texts + line.apps > 0
export const isApproved = (line: AccountJoinLine | undefined) => line?.approval.state === "approved"

/** Apps in which more than one of the accounts that take part has something stored, with those accounts. */
export function appsToChoose(view: AccountJoinView | null): AccountJoinApp[] {
  const takingPart = new Set([view?.current, ...(view?.others.filter(isApproved) ?? [])].map(line => line?.account))
  return (view?.apps_in_several ?? [])
    .map(app => ({ ...app, accounts: app.accounts.filter(account => takingPart.has(account)) }))
    .filter(app => app.accounts.length > 1)
}

export const isDecided = ({ view, choices }: Pick<LocalUiAccountJoinState, "view" | "choices">) =>
  appsToChoose(view).every(({ app, accounts }) => accounts.includes(choices[app] ?? ""))

// The kernel's own refusals are written for the person; anything else is a fault on the way.
const refusal = (error: unknown) => error instanceof Error ? /`accounts\.join` failed: (.+)$/s.exec(error.message)?.[1] : undefined

export function localUiAccountJoin(deps: {
  readonly request: (request: Record<string, unknown>) => Promise<unknown>
  readonly linkUp: () => Promise<void>
  /** The person signed in to bring everything along, so the dialog opens by itself if there is something to bring. */
  readonly bringAlong: boolean
  readonly wait: (ms: number) => Promise<void>
}): LocalUiAccountJoin {
  const state = createStore<LocalUiAccountJoinState>({ view: null, open: false, joining: false, asking: [], problems: {}, choices: {} })
  const change = (next: Partial<LocalUiAccountJoinState>) => state.update(now => ({ ...now, ...next }))
  let bringAlong = deps.bringAlong
  let following = false

  const ask = async (request: AccountJoinRequest): Promise<AccountJoinView> => {
    const answer = await deps.request({ ...request }) as { AccountJoin?: { view?: AccountJoinView } } | null
    const view = answer?.AccountJoin?.view
    if (!view) throw new Error("unexpected answer: expected AccountJoin")
    change({ view })
    return view
  }
  const waiting = () => {
    const { view } = state.get()
    return view !== null && [view.current, ...view.others].some(line => line?.approval.state === "waiting")
  }
  /** Asks about the open codes while the dialog is open. */
  const follow = async () => {
    if (following) return
    following = true
    try {
      while (state.get().open && !state.get().joining && waiting()) {
        await deps.wait(5000)
        if (state.get().open && !state.get().joining) await ask(checkAccountApprovalsRequest()).catch(() => {})
      }
    } finally { following = false }
  }
  const without = (account: string) => Object.fromEntries(Object.entries(state.get().problems).filter(([key]) => key !== account))

const defaultDisconnectedMessage = "Chariox was restarted and this page was not let back in. Open Chariox again from its icon to check your accounts."

  /** The restart ends the link; the kernel tells afterwards what became of the order. */
  const outcome = async (before: AccountJoinOutcome | undefined, answered: boolean): Promise<{ readonly outcome: AccountJoinOutcome | null } | { readonly disconnected: string }> => {
    for (;;) {
      await deps.wait(1000)
      try { await deps.linkUp() } catch (error) {
        return { disconnected: error instanceof Error && error.message ? error.message : defaultDisconnectedMessage }
      }
      let last: AccountJoinOutcome | undefined
      try { last = (await ask(lookAtAccountsRequest())).last } catch (error) {
        if (error instanceof RelayAccessEndedError) {
          return { disconnected: error.message || defaultDisconnectedMessage }
        }
        continue
      }
      if (last?.state === "ordered") continue
      return { outcome: last && (answered || JSON.stringify(last) !== JSON.stringify(before)) ? last : null }
    }
  }

  return {
    state,
    async look() {
      try { await deps.linkUp() } catch { return }
      let view: AccountJoinView
      try { view = await ask(lookAtAccountsRequest()) } catch { return }
      if (bringAlong && view.current && view.others.some(hasThings)) this.open()
      bringAlong = false
    },
    open() {
      change({ open: true, result: undefined, problem: undefined, disconnected: undefined })
      void follow()
    },
    close() { if (!state.get().joining) change({ open: false }) },
    async approve(account) {
      if (state.get().joining || state.get().asking.includes(account)) return
      change({ asking: [...state.get().asking, account], problems: without(account), problem: undefined })
      try { await ask(approveAccountRequest(account)) } catch (error) {
        console.error("[account] no approval could be asked for", error)
        change({ problems: { ...without(account), [account]: refusal(error) ?? "Chariox Cloud could not be reached." } })
      }
      change({ asking: state.get().asking.filter(other => other !== account) })
      void follow()
    },
    choose(app, account) { if (!state.get().joining) change({ choices: { ...state.get().choices, [app]: account }, problem: undefined }) },
    async join() {
      const { view, joining, choices } = state.get()
      const accounts = view?.others.filter(isApproved).map(line => line.account) ?? []
      if (joining || !isApproved(view?.current) || accounts.length === 0 || !isDecided({ view, choices })) return
      const apps = Object.fromEntries(appsToChoose(view).map(({ app }) => [app, choices[app]!]))
      change({ joining: true, problem: undefined, disconnected: undefined, result: undefined })
      let answered = false
      try {
        await ask(joinAccountsRequest(accounts, apps))
        answered = true
      } catch (error) {
        const reason = refusal(error)
        if (reason) {
          // An approval may have expired meanwhile.
          await ask(lookAtAccountsRequest()).catch(() => {})
          return change({ joining: false, problem: reason })
        }
        // The answer can get lost with the link: whether it was ordered shows after the restart.
        console.error("[account] the order was not answered", error)
      }
      const waited = await outcome(view?.last, answered)
      if ("disconnected" in waited) return change({ joining: false, disconnected: waited.disconnected })
      const result = waited.outcome
      if (result?.state === "moved" || result?.state === "done") change({ joining: false, result })
      else change({ joining: false, problem: result?.reason?.replace(/^.*`accounts\.join` failed: /s, "") ?? "The device did not take the order. Try again." })
    },
  }
}
