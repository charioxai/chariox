// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings → Machines: the Cloud account of the device this page belongs to. An agent cannot reach these controls: none is a UI action.
import { Icon } from "./icon.js"
import { BeforeSignIn, NotShownHere } from "./settings-account-join.js"
import { ensureSettingsAccountsStyles } from "./settings-accounts-styles.js"
import { ShellLink } from "./shell-link.js"
import { useStore } from "./use-store.js"
import type { LocalUiAccount } from "@chariox/ui-web-platform/local-ui-account"
import { hasThings } from "@chariox/ui-web-platform/local-ui-account-join"
import { memo, useEffect, useState } from "react"

const Waiting = ({ text, hint }: { readonly text: string; readonly hint?: string }) => (
  <div className="settings-account-waiting" role="status">
    <span className="agent-dot working" aria-hidden="true" />
    <div className="settings-account-waiting-text"><p>{text}</p>{hint ? <small className="settings-account-hint">{hint}</small> : null}</div>
  </div>
)

export const CloudAccount = memo(function CloudAccount({ account }: { readonly account: LocalUiAccount }) {
  ensureSettingsAccountsStyles()
  const state = useStore(account.state)
  const stored = useStore(account.others.state).view?.others.filter(hasThings) ?? []
  const [asking, setAsking] = useState(false)
  const [choosing, setChoosing] = useState(false)
  const signIn = (bringAlong: boolean) => { setChoosing(false); void account.signIn(bringAlong) }
  useEffect(() => { void account.read() }, [account])
  return (
    <section className="settings-account-group" aria-label="Account" data-cloud-account={state.phase}>
      <h3 className="settings-window-section">Account</h3>
      {state.phase === "signed-out" ? <>
        {state.problem ? <p role="alert">{state.problem}</p> : <p className="settings-accounts-note">Connect an account to use your other machines here. This device keeps working on its own.</p>}
        {choosing ? <BeforeSignIn others={stored} signIn={signIn} cancel={() => setChoosing(false)} />
          : <button type="button" className="nav-row nav-row-primary" data-action="connect-account" onClick={() => { if (stored.length > 0) setChoosing(true); else signIn(false) }}><Icon name="plus" /><span>Connect an account</span></button>}
      </> : null}
      {state.phase === "starting" ? <Waiting text="Getting a code…" /> : null}
      {state.phase === "waiting" ? <>
        <p>Open the approval page, sign in there and approve this code:</p>
        <p><code className="settings-account-code">{state.code}</code></p>
        <div className="settings-account-login-links">
          <ShellLink className="button-inverted" href={state.url} target="_blank" rel="noopener noreferrer" data-action="open-approval"><Icon name="popout" /><span>Open approval page</span></ShellLink>
          <button type="button" className="button-secondary" data-action="cancel-sign-in" onClick={() => account.cancel()}>Cancel</button>
        </div>
        <p className="settings-accounts-note">On another device: open {new URL(state.url).host}{new URL(state.url).pathname} and enter the code.</p>
        <Waiting text="Waiting for your approval" hint="This page continues by itself when you have approved." />
      </> : null}
      {state.phase === "signed-in" ? <>
        <div className="inner-list-row status-row"><Icon name="cloud" /><span className="settings-kernel-name">{state.email}</span><small className="nav-row-count">Signed in</small></div>
        {state.problem ? <p role="alert">{state.problem}</p> : null}
        {asking && !state.problem ? <>
          <p>Sign out on this device? Its Rooms and agents stay and keep working. Your other machines are no longer shown here. Signing out also deletes the website sign-ins in this device's Browser app.</p>
          <div className="settings-account-login-links">
            <button type="button" className="button-inverted" data-action="confirm-sign-out" onClick={() => { void account.signOut() }}>Sign out</button>
            <button type="button" className="button-secondary" data-action="keep-account" onClick={() => setAsking(false)}>Cancel</button>
          </div>
        </> : <button type="button" className="button-secondary settings-accounts-refresh" data-action="sign-out" onClick={() => { if (state.problem) void account.signOut(); else setAsking(true) }}>{state.problem ? "Try again" : "Sign out"}</button>}
        <NotShownHere joining={account.others} />
      </> : null}
      {state.phase === "signing-out" ? <Waiting text="Signing out…" hint="Without a connection to Chariox Cloud this can take half a minute." /> : null}
      {state.phase === "finished" ? <Waiting text="Opening Chariox again…" /> : null}
    </section>
  )
})
