// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Wire helpers for bringing one person's accounts on a kernel together (Local 1085, row 1900).

export const ACCOUNT_JOIN_PROTOCOL_VERSION = 1085

export type AccountApproval =
  | { readonly state: "none" }
  | { readonly state: "waiting"; readonly user_code: string; readonly verification_url: string; readonly until_ms: number }
  | { readonly state: "approved"; readonly until_ms: number }
  | { readonly state: "refused"; readonly reason: string }

export interface AccountJoinLine {
  readonly account: string
  readonly rooms: number
  readonly agents: number
  readonly texts: number
  readonly apps: number
  readonly first_used_ms?: number
  readonly last_used_ms?: number
  /** Of the signed-in account, and of another one once it has approved. */
  readonly email?: string
  readonly approval: AccountApproval
}

export interface AccountJoinOutcome {
  /** `failed`: nothing was changed. */
  readonly state: "ordered" | "moved" | "done" | "failed"
  readonly accounts: readonly string[]
  readonly reason?: string
  readonly apps_put_aside?: readonly string[]
  /** Unsent drafts and Desks beyond what one account can have. */
  readonly left_out?: number
}

/** An App in which more than one account has something stored. */
export interface AccountJoinApp {
  readonly app: string
  readonly name: string
  readonly accounts: readonly string[]
}

export interface AccountJoinView {
  /** The signed-in account, which receives everything. */
  readonly current?: AccountJoinLine
  /** Accounts whose things are stored on the kernel and not shown. */
  readonly others: readonly AccountJoinLine[]
  readonly apps_in_several?: readonly AccountJoinApp[]
  readonly last?: AccountJoinOutcome
}

export type AccountJoinAction =
  | { readonly action: "look" }
  | { readonly action: "approve"; readonly account: string }
  | { readonly action: "check" }
  | { readonly action: "join"; readonly accounts: readonly string[]; readonly apps?: Readonly<Record<string, string>> }

export interface AccountJoinRequest {
  readonly AccountJoin: AccountJoinAction
}

/** Changes nothing and asks nobody. */
export const lookAtAccountsRequest = (): AccountJoinRequest => ({ AccountJoin: { action: "look" } })

/** Asks for a code with which the person approves `account` in the browser. */
export const approveAccountRequest = (account: string): AccountJoinRequest => ({ AccountJoin: { action: "approve", account } })

export const checkAccountApprovalsRequest = (): AccountJoinRequest => ({ AccountJoin: { action: "check" } })

/**
 * Restarts the kernel once. Every account named here and the signed-in one must have approved. `apps` says for each App in
 * `apps_in_several` that two of them use whose copy goes on.
 */
export const joinAccountsRequest = (accounts: readonly string[], apps: Readonly<Record<string, string>> = {}): AccountJoinRequest => ({
  AccountJoin: { action: "join", accounts, ...(Object.keys(apps).length > 0 ? { apps } : {}) },
})
