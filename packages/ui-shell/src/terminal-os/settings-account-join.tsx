// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings → Machines → Account: what other accounts have on this device, and bringing them to the signed-in one (row 1900).
// The approvals are the person's own, given in the browser: none of these controls is a UI action.
import { SteadyLabel } from "../design-system/SteadyLabel.js"
import { Overlay } from "./overlay.js"
import { ShellLink } from "./shell-link.js"
import { useStore } from "./use-store.js"
import type { AccountJoinApp, AccountJoinLine } from "@chariox/kernel-client/account-join"
import { appsToChoose, hasThings, isApproved, isDecided, type LocalUiAccountJoin, type LocalUiAccountJoinState } from "@chariox/ui-web-platform/local-ui-account-join"
import { memo, useEffect } from "react"
import { announceStoredDraftsAdded } from "./data/prompt-draft-events.js"

type Things = Pick<AccountJoinLine, "rooms" | "agents" | "texts" | "apps">

const number = (count: number, one: string, more = `${one}s`) => `${count} ${count === 1 ? one : more}`

/** "15 Rooms, 17 agents, 2 Apps": what is there, without the kinds of which there is nothing. */
export function thingsText(lines: readonly Things[]): string {
  const sum = (kind: keyof Things) => lines.reduce((total, line) => total + line[kind], 0)
  const kinds = [[sum("rooms"), "Room"], [sum("agents"), "agent"], [sum("texts"), "text"], [sum("apps"), "App"]] as const
  return kinds.filter(([count]) => count > 0).map(([count, one]) => number(count, one)).join(", ")
}

export function usedText({ first_used_ms: first, last_used_ms: last }: Pick<AccountJoinLine, "first_used_ms" | "last_used_ms">): string {
  if (first === undefined || last === undefined) return "Earlier account"
  const day = (at: number) => new Date(at).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" })
  return day(first) === day(last) ? `Used on ${day(first)}` : `Used ${day(first)} – ${day(last)}`
}

/** Shown before a sign-in on a device that has something of an account. */
export const BeforeSignIn = memo(function BeforeSignIn({ others, signIn, cancel }: { readonly others: readonly AccountJoinLine[]; readonly signIn: (bringAlong: boolean) => void; readonly cancel: () => void }) {
  return <>
    <p>This device shows Rooms, agents, texts and Apps only to the account they were made with. With another account, {thingsText(others)} are not shown. They stay stored.</p>
    <div className="settings-account-login-links">
      <button type="button" className="button-inverted" data-action="sign-in-bring-along" onClick={() => signIn(true)}>Sign in and bring everything along</button>
      <button type="button" className="button-secondary" data-action="sign-in-without" onClick={() => signIn(false)}>Sign in without it</button>
      <button type="button" className="button-secondary" data-action="cancel-before-sign-in" onClick={cancel}>Cancel</button>
    </div>
  </>
})

function resultText({ result, view }: LocalUiAccountJoinState): string {
  const aside = result?.apps_put_aside?.length ?? 0
  const together = view?.others.some(hasThings) ? "The approved accounts are together now." : "Everything is together now."
  const apps = aside === 0 ? "" : ` ${aside === 1 ? "One App was" : `${aside} Apps were`} put aside, with everything stored in ${aside === 1 ? "it" : "them"}.`
  const leftOut = result?.left_out ?? 0
  const drafts = leftOut === 0 ? "" : ` ${number(leftOut, "unsent draft or Desk", "unsent drafts or Desks")} did not fit and ${leftOut === 1 ? "is" : "are"} not shown.`
  return `${together}${apps}${drafts}`
}

/** While signed in: what is stored here and not shown, and the way to bring it together. */
export const NotShownHere = memo(function NotShownHere({ joining }: { readonly joining: LocalUiAccountJoin }) {
  const state = useStore(joining.state)
  const others = state.view?.current ? state.view.others.filter(hasThings) : []
  // The page stays open over the join: what was not sent under the other accounts shows without a reload.
  useEffect(() => { if (state.result) announceStoredDraftsAdded() }, [state.result])
  return <>
    {state.result && !state.open ? <p role="status">{resultText(state)}</p> : null}
    {others.length > 0 ? <>
      <p className="settings-accounts-note" data-not-shown-here>Not shown here: {thingsText(others)} from {number(others.length, "other account")}.</p>
      <button type="button" className="button-secondary settings-accounts-refresh" data-action="bring-together" onClick={() => joining.open()}>Bring them together…</button>
    </> : null}
    {state.open ? <JoinDialog joining={joining} state={state} /> : null}
  </>
})

const JoinDialog = memo(function JoinDialog({ joining, state }: { readonly joining: LocalUiAccountJoin; readonly state: LocalUiAccountJoinState }) {
  const current = state.view?.current
  const others = state.view?.others.filter(hasThings) ?? []
  const approved = others.filter(isApproved)
  const apps = appsToChoose(state.view)
  const nameOf = (account: string) => account === current?.account ? current.email ?? "This account" : others.find(line => line.account === account)?.email ?? `Account ${others.findIndex(line => line.account === account) + 1}`
  const close = () => joining.close()
  return (
    <Overlay label="Bring accounts together" className="app-popup settings-account-popup" layer="app-popup-layer" dismissible={!state.joining} onClose={close}>
      <div className="app-popup-body" data-account-join>
        {state.result ? <p role="status">{resultText(state)}</p> : <>
          <p>Choose only accounts that are yours. Chariox restarts once.</p>
          <ul className="settings-account-join-list">
            {current ? <JoinLine key={current.account} joining={joining} state={state} line={current} name={current.email ?? "This account"} own /> : null}
            {others.map((line, index) => <JoinLine key={line.account} joining={joining} state={state} line={line} name={line.email ?? `Account ${index + 1}`} />)}
          </ul>
          {approved.length > 0 ? <p>You are bringing along {thingsText(approved)}.{isApproved(current) ? "" : " Approve the account you use now, too."}</p> : null}
          {apps.map(app => <AppChoice key={app.app} joining={joining} state={state} app={app} nameOf={nameOf} />)}
          {approved.length > 0 ? <small className="settings-account-hint" data-join-limits>Unsent drafts and text rules come along. Where two accounts have a draft in the same place or a rule for the same number, the one of the account you use now stays; if it has text rules, so does its rule for all other numbers. One account keeps up to 16 drafts. The Desks on this page stay as they are.</small> : null}
          {state.problem ? <p role="alert">Nothing was changed: {state.problem}</p> : null}
          {state.joining ? <div className="settings-account-waiting" role="status"><span className="agent-dot working" aria-hidden="true" /><div className="settings-account-waiting-text"><p>Bringing everything together…</p><small className="settings-account-hint">Chariox restarts once. This page continues by itself.</small></div></div> : null}
        </>}
        <footer className="dialog-actions">
          <button type="button" className="button-secondary" data-autofocus data-action="close-account-join" disabled={state.joining} onClick={close}>{state.result ? "Close" : "Cancel"}</button>
          {state.result ? null : <button type="button" className="button-inverted" data-action="join-accounts" disabled={state.joining || !isApproved(current) || approved.length === 0 || !isDecided(state)} onClick={() => { void joining.join() }}>Bring together</button>}
        </footer>
      </div>
    </Overlay>
  )
})

const approveAccountLabels = ["Approve", "New code", "Getting a code…"] as const

const JoinLine = memo(function JoinLine({ joining, state, line, name, own = false }: { readonly joining: LocalUiAccountJoin; readonly state: LocalUiAccountJoinState; readonly line: AccountJoinLine; readonly name: string; readonly own?: boolean }) {
  const { approval } = line
  const asking = state.asking.includes(line.account)
  const problem = state.problems[line.account] ?? (approval.state === "refused" ? approval.reason : undefined)
  return (
    <li className="settings-account-join-line" data-join-account={line.account} data-approval={approval.state}>
      <div className="settings-account-main">
        <span className="settings-account-text"><strong>{name}</strong><small>{own ? "The account you use now" : `${usedText(line)} · ${thingsText([line])}`}</small></span>
        {approval.state === "approved" ? <span className="settings-account-hint">Approved</span>
          : <button type="button" className="button-secondary" data-action="approve-account" aria-label={`Approve ${name}`} disabled={asking || state.joining} onClick={() => { void joining.approve(line.account) }}><SteadyLabel label={asking ? "Getting a code…" : approval.state === "waiting" ? "New code" : "Approve"} states={approveAccountLabels} /></button>}
      </div>
      {approval.state === "waiting" && !asking ? <>
        <p>Open the approval page, sign in there with this account and approve this code: <code className="settings-account-code">{approval.user_code}</code></p>
        <div className="settings-account-login-links"><ShellLink className="button-inverted" href={approval.verification_url} target="_blank" rel="noopener noreferrer" data-action="open-account-approval">Open approval page</ShellLink></div>
      </> : null}
      {problem && !asking ? <p role="alert">{own ? problem : `Can't be approved right now. ${problem} ${keptText(line)}`}</p> : null}
    </li>
  )
})

/** Two accounts have something stored in one App, which one account runs once: only the person knows whose goes on. */
const AppChoice = memo(function AppChoice({ joining, state, app, nameOf }: { readonly joining: LocalUiAccountJoin; readonly state: LocalUiAccountJoinState; readonly app: AccountJoinApp; readonly nameOf: (account: string) => string }) {
  return (
    <fieldset className="settings-account-app-choice" data-choose-app={app.app} disabled={state.joining}>
      <legend>Whose {app.name} goes on?</legend>
      {app.accounts.map(account => <label key={account}>
        <input type="radio" name={`account-join-${app.app}`} value={account} checked={state.choices[app.app] === account} onChange={() => joining.choose(app.app, account)} /> {nameOf(account)}
      </label>)}
      <small className="settings-account-hint">Several accounts have something stored in {app.name}. The other one is put aside: it stays stored on this device, but is not shown, and its connected accounts and permissions end.</small>
    </fieldset>
  )
})

const keptText = (line: AccountJoinLine) => `What it has here (${thingsText([line])}) stays stored on this device and stays hidden. Nothing is lost; you can try again at any time.`
