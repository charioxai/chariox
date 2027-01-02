// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings → Machines: the Cloud account of the device this page belongs to.
import { ActionButton } from "../design-system/ActionButton.js"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { BeforeSignIn, NotShownHere } from "./settings-account-join.js"
import { ensureSettingsAccountsStyles } from "./settings-accounts-styles.js"
import { ShellLink } from "./shell-link.js"
import { useSettingsCommands } from "./ui-actions/settings-commands.js"
import { useStore } from "./use-store.js"
import type { LocalUiAccount } from "@chariox/ui-web-platform/local-ui-account"
import { hasThings } from "@chariox/ui-web-platform/local-ui-account-join"
import { memo, useEffect, useRef, useState } from "react"

const Waiting = ({ text, hint }: { readonly text: string; readonly hint?: string }) => (
  <div className="settings-account-waiting" role="status">
    <span className="agent-dot working" aria-hidden="true" />
    <div className="settings-account-waiting-text"><p>{text}</p>{hint ? <small className="settings-account-hint">{hint}</small> : null}</div>
  </div>
)

export const CloudAccount = memo(function CloudAccount({ account }: { readonly account: LocalUiAccount }) {
  ensureSettingsAccountsStyles()
  const root = useRef<HTMLElement>(null)
  const state = useStore(account.state)
  const stored = useStore(account.others.state).view?.others.filter(hasThings) ?? []
  const [asking, setAsking] = useState(false)
  const [choosing, setChoosing] = useState(false)
  const signIn = (bringAlong: boolean) => { setChoosing(false); void account.signIn(bringAlong) }
  useEffect(() => { void account.read() }, [account])
  useSettingsCommands(root, envelope => {
    if (envelope.command.kind !== "cloudAccount") return
    envelope.handled = true
    const { action } = envelope.command
    if (action === "cancel_sign_in") {
      const current = account.state.get()
      if (current.phase !== "starting" && current.phase !== "waiting") {
        envelope.code = "not_signing_in"
        envelope.message = "No Cloud sign-in is in progress."
        return
      }
      account.cancel()
      envelope.detail = { phase: "signed-out", cancelled: true }
      return
    }
    envelope.pending = (async () => {
      if (account.state.get().phase === "checking") await account.read()
      const current = account.state.get()
      if (action === "sign_in") {
        if (current.phase === "signed-in") {
          envelope.detail = { phase: "signed-in", email: current.email }
          return
        }
        if (current.phase === "waiting") {
          envelope.detail = { phase: "waiting", code: current.code, url: current.url }
          return
        }
        await account.signIn()
        const after = account.state.get()
        if (after.phase === "waiting") {
          envelope.detail = { phase: "waiting", code: after.code, url: after.url }
        } else if (after.phase === "finished") {
          envelope.detail = { phase: "finished", signed_in: true }
        } else if (after.phase === "signed-in") {
          envelope.detail = { phase: "signed-in", email: after.email }
        } else {
          envelope.code = "cloud_sign_in_failed"
          envelope.message = (after.phase === "signed-out" && after.problem) ? after.problem : "Could not start Cloud sign-in."
        }
        return
      }
      if (current.phase !== "signed-in") {
        envelope.code = "not_signed_in"
        envelope.message = "This device is not signed in to Cloud."
        return
      }
      setAsking(false)
      await account.signOut()
      const after = account.state.get()
      if (after.phase === "finished") {
        envelope.detail = { phase: "finished", signed_out: true, email: current.email }
      } else {
        envelope.code = "cloud_sign_out_failed"
        envelope.message = (after.phase === "signed-in" && after.problem) ? after.problem : "Could not sign out of Cloud."
      }
    })()
  })
  return (
    <section ref={root} className="settings-account-group" aria-label="Account" data-cloud-account={state.phase}>
      <h3 className="settings-window-section">Account</h3>
      {state.phase === "signed-out" ? <>
        {state.problem ? <p role="alert">{state.problem}</p> : <p className="settings-accounts-note">Connect an account to use your other machines here. This device keeps working on its own.</p>}
        {choosing ? <BeforeSignIn others={stored} signIn={signIn} cancel={() => setChoosing(false)} />
          : <ActionControl action="account.sign_in"><NavRowButton className="nav-row-primary" data-action="connect-account" onClick={() => { if (stored.length > 0) setChoosing(true); else signIn(false) }}><Icon name="plus" /><span>Connect an account</span></NavRowButton></ActionControl>}
      </> : null}
      {state.phase === "starting" ? <Waiting text="Getting a code…" /> : null}
      {state.phase === "waiting" ? <>
        <p>Open the approval page, sign in there and approve this code:</p>
        <p><code className="settings-account-code">{state.code}</code></p>
        <div className="settings-account-login-links">
          <ShellLink className="button-inverted" href={state.url} target="_blank" rel="noopener noreferrer" data-action="open-approval"><Icon name="popout" /><span>Open approval page</span></ShellLink>
          <ActionControl action="account.cancel_sign_in"><ActionButton kind="secondary" data-action="cancel-sign-in" onClick={() => account.cancel()}>Cancel</ActionButton></ActionControl>
        </div>
        <p className="settings-accounts-note">On another device: open {new URL(state.url).host}{new URL(state.url).pathname} and enter the code.</p>
        <Waiting text="Waiting for your approval" hint="This page continues by itself when you have approved." />
      </> : null}
      {state.phase === "signed-in" ? <>
        <div className="inner-list-row status-row"><Icon name="cloud" /><span className="settings-kernel-name">{state.email}</span><small className="nav-row-count">Signed in</small></div>
        {state.problem ? <p role="alert">{state.problem}</p> : null}
        {asking && !state.problem ? <>
          <p>Sign out on this device? Its Rooms, agents and website sign-ins stay and keep working. Your other machines are no longer shown here.</p>
          <div className="settings-account-login-links">
            <ActionControl action="account.sign_out"><ActionButton kind="inverted" data-action="confirm-sign-out" onClick={() => { void account.signOut() }}>Sign out</ActionButton></ActionControl>
            <ActionButton kind="secondary" data-action="keep-account" onClick={() => setAsking(false)}>Cancel</ActionButton>
          </div>
        </> : <ActionControl action="account.sign_out"><ActionButton kind="secondary" className="settings-accounts-refresh" data-action="sign-out" onClick={() => { if (state.problem) void account.signOut(); else setAsking(true) }}>{state.problem ? "Try again" : "Sign out"}</ActionButton></ActionControl>}
        <NotShownHere joining={account.others} />
      </> : null}
      {state.phase === "signing-out" ? <Waiting text="Signing out…" hint="Without a connection to Chariox Cloud this can take half a minute." /> : null}
      {state.phase === "finished" ? <Waiting text="Opening Chariox again…" /> : null}
    </section>
  )
})
