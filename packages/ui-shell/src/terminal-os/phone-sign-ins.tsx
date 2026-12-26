// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings → Machines at the phone's own screen: signing in the person's other devices with this phone (row 1926).
// A browser elsewhere never shows this. Off by default; no PIN is required.
import { memo, useCallback, useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from "react"
import type { SignedInDevice, WaitingDevice } from "@chariox/kernel-client/device"
import type { KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { kernelSignsInDevices, phoneSignInsRefusal, startPhoneSignIns, type PhoneSignInsState } from "@chariox/terminal-domain/phone-sign-ins"
import { useOwnScreenKernel } from "./data/use-lock-enforcement.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { Overlay } from "./overlay.js"
import { formatRecentTimestamp } from "./recent-timestamp.js"
import { useScreenBlanked } from "./screen-lock-context.js"
import { SettingsRow } from "./settings-row.js"

const phoneSignInsStyles = `
.terminal-os .phone-sign-ins { display: grid; gap: var(--density-gap); }
.terminal-os .phone-sign-ins .kernel-choice-name > :is(span, small) { white-space: normal; overflow-wrap: anywhere; }
.terminal-os .phone-sign-ins-sheet { display: grid; gap: calc(var(--density-gap) * 1.5); }
.terminal-os .phone-sign-ins-sheet :is(p, h3, ol, dl, dd) { margin: 0; overflow-wrap: anywhere; }
.terminal-os .phone-sign-ins-sheet ol { display: grid; gap: var(--density-gap); padding-left: calc(var(--px) * 20); }
.terminal-os .phone-sign-ins-code.phone-sign-ins-code { text-align: center; letter-spacing: 0.08em; font-weight: 600; font-variant-numeric: tabular-nums; }
.terminal-os .phone-sign-ins-facts { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--density-gap) calc(var(--px) * 16); }
.terminal-os .phone-sign-ins-facts dt { color: var(--muted); }
.terminal-os .phone-sign-ins-facts small { display: block; color: var(--muted); }
.terminal-os .phone-sign-ins-problem { color: var(--danger); }
`
warmHeadStyle("phone-sign-ins", phoneSignInsStyles)

/** How often the page looks while something is on its way: the permission, an unanswered approval, the approved device. */
const LOOK_AGAIN_MS = 2_000

type Step =
  | { readonly at: "code" }
  | { readonly at: "compare"; readonly waiting: WaitingDevice }
  | { readonly at: "unsure"; readonly waiting: WaitingDevice }
  | { readonly at: "approved"; readonly waiting: WaitingDevice }
  | { readonly at: "said"; readonly text: string }

/** A sign-in under the device's name since it asked for the code. */
const isIn = (state: PhoneSignInsState, waiting: WaitingDevice): boolean =>
  state.devices.some(device => device.device === waiting.device && Date.parse(device.signed_in_at) >= Date.parse(waiting.requested_at))

export const PhoneSignIns = memo(function PhoneSignIns({ navigator, kernels }: {
  readonly navigator: Navigator
  readonly kernels: readonly OutlineKernel[]
}) {
  const kernel = useOwnScreenKernel(kernels)
  if (!kernel || !kernelSignsInDevices(kernel)) return null
  return <ThisPhoneSignsIn key={kernel.id} navigator={navigator} kernelId={kernel.id} phoneName={kernel.name} />
})

const ThisPhoneSignsIn = memo(function ThisPhoneSignsIn({ navigator, kernelId, phoneName }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly phoneName: string
}) {
  useHeadStyle("phone-sign-ins", phoneSignInsStyles)
  const phone = useMemo(() => startPhoneSignIns(request => navigator.requestKernel(kernelId, request)), [navigator, kernelId])
  const [state, setState] = useState<PhoneSignInsState | null>(null)
  const [step, setStep] = useState<Step | null>(null)
  const [unread, setUnread] = useState<string | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const shown = useRef(true)
  useEffect(() => { shown.current = true; return () => { shown.current = false } }, [])

  const look = useCallback(async (): Promise<PhoneSignInsState | null> => {
    try {
      const next = await phone.status()
      if (shown.current) { setState(next); setUnread(null) }
      return next
    } catch (error) {
      if (shown.current) setUnread(phoneSignInsRefusal(error).text)
      return null
    }
  }, [phone])
  useEffect(() => { void look() }, [look])

  /** Asks for the code itself: the list has the device only once it fetched its sign-in. */
  const settle = useCallback(async (waiting: WaitingDevice): Promise<Step | null> => {
    try {
      const now = await phone.showCode(waiting.code)
      return now.approved ? { at: "approved", waiting } : { at: "said", text: "It did not work. Nothing was approved. You can type the same code again." }
    } catch (error) {
      const refusal = phoneSignInsRefusal(error)
      return refusal.noAnswer ? null : { at: "said", text: refusal.text }
    }
  }, [phone])

  // An approved device is on its way, also when the person has closed the sheet.
  const [expected, setExpected] = useState<WaitingDevice | null>(null)
  useEffect(() => { if (step?.at === "approved") setExpected(step.waiting) }, [step])
  const unsure = step?.at === "unsure" ? step.waiting : null
  const screenBlanked = useScreenBlanked()
  const waits = !screenBlanked && (unsure !== null || expected !== null || (step?.at === "code" && state?.permission !== "on"))
  useEffect(() => {
    if (!waits) return
    let timer: number | undefined, ended = false
    const again = () => {
      timer = window.setTimeout(async () => {
        if (unsure) {
          const next = await settle(unsure)
          if (!ended && next) return setStep(next)
        } else {
          const next = await look()
          if (ended) return
          // Only a list that was read can tell: without one, keep looking.
          const said = !expected || !next ? null
            : isIn(next, expected) ? `${expected.device} is signed in.`
              : Date.now() > Date.parse(expected.expires_at) ? `${expected.device} did not answer in time. It was not signed in. Get a new code there.` : null
          if (said) {
            setExpected(null)
            setStep(current => current?.at === "approved" ? { at: "said", text: said } : current)
            return
          }
        }
        if (!ended) again()
      }, LOOK_AGAIN_MS)
    }
    again()
    return () => { ended = true; window.clearTimeout(timer) }
  }, [waits, unsure, expected, look, settle])

  /** One request at a time. What it could not do is said where the person is. */
  const ask = async (request: () => Promise<Step | null>, unsure?: () => Step) => {
    if (busy) return
    setBusy(true)
    setProblem(null)
    try {
      const next = await request()
      if (!shown.current) return
      setStep(next)
      void look()
    } catch (error) {
      if (!shown.current) return
      const refusal = phoneSignInsRefusal(error)
      if (refusal.unsure && unsure) setStep(unsure())
      else setProblem(refusal.text)
    } finally { if (shown.current) setBusy(false) }
  }
  const go = (next: Step | null) => { setProblem(null); setStep(next) }

  const approve = (waiting: WaitingDevice) => ask(
    async () => { await phone.approve(waiting.code); return { at: "approved", waiting } },
    () => ({ at: "unsure", waiting }),
  )
  const allow = () => ask(async () => {
    await phone.allow()
    await look()
    return { at: "code" }
  })

  return (
    <div className="phone-sign-ins" data-phone-sign-ins>
      <button type="button" className="button-secondary" data-action="phone-sign-in-device" onClick={() => { go({ at: "code" }); void look() }}>Sign in another device</button>
      {state?.permission === "on" ? (
        <SettingsRow label="This phone may sign in other devices" detail="To turn it on again you need a browser where you signed in the normal way."
          action={<button type="button" className="button-secondary" data-action="phone-sign-ins-off" disabled={busy} onClick={() => void ask(async () => { await phone.disallow(); return null })}>Turn off</button>} />
      ) : null}
      {state && state.devices.length > 0 ? <>
        <h3 className="settings-window-section">Signed in with your phone</h3>
        {state.devices.map(device => (
          <SettingsRow key={device.id} label={device.device} detail={deviceFacts(device)}
            action={<button type="button" className="button-danger" aria-label={`Sign out ${device.device}`} disabled={busy} onClick={() => void ask(async () => { await phone.signOut(device.id); return null })}>Sign out</button>} />
        ))}
        <p className="settings-note">Sign out takes the device’s access away at once. Your machines keep running.</p>
      </> : null}
      {!step && problem ? <p className="settings-note phone-sign-ins-problem" role="alert">{problem}</p> : null}
      {step ? (
        <Overlay label={stepTitle(step)} className="app-popup" layer="app-popup-layer" onClose={() => go(null)}>
          <div className="app-popup-body phone-sign-ins-sheet" data-phone-sign-in-step={step.at}>
            {step.at === "compare" ? (
              <CompareStep waiting={step.waiting} busy={busy} problem={problem}
                onApprove={() => void approve(step.waiting)}
                onRefuse={() => void ask(async () => { await phone.refuse(step.waiting.code); return { at: "said", text: "Refused. The device was not signed in." } })} />
            ) : step.at === "code" ? (
              <CodeStep state={state} unread={unread} phoneName={phoneName} busy={busy} problem={problem}
                onAllow={() => void allow()}
                onCode={code => void ask(async () => {
                  const waiting = await phone.showCode(code)
                  if (!waiting.approved) return { at: "compare", waiting }
                  setProblem("You already approved this code. To sign in again, get a new code on the device.")
                  return { at: "code" }
                })} />
            ) : <>
              <h3>{stepTitle(step)}</h3>
              <p role="status">{step.at === "said" ? step.text
                : step.at === "approved" ? `Approved. ${step.waiting.device} signs in now.`
                  : "We don’t know yet if it worked. This page checks again by itself."}</p>
              <div className="dialog-actions"><button type="button" className="button-inverted" onClick={() => go(null)}>Close</button></div>
            </>}
          </div>
        </Overlay>
      ) : null}
    </div>
  )
})

function stepTitle(step: Step): string {
  if (step.at === "compare") return "Is this your device?"
  return "Sign in another device"
}

const place = (known: string | undefined) => known ? `Near ${known}` : "Place not known"

function deviceFacts(device: SignedInDevice): string {
  const signedIn = formatRecentTimestamp(Date.parse(device.signed_in_at))
  const until = formatRecentTimestamp(Date.parse(device.expires_at))
  return [place(device.place), signedIn, until && `until ${until}`].filter(Boolean).join(" · ")
}

const Problem = ({ text }: { readonly text: string | null }) => text ? <p className="phone-sign-ins-problem" role="alert">{text}</p> : null

const CodeStep = memo(function CodeStep({ state, unread, phoneName, busy, problem, onAllow, onCode }: {
  readonly state: PhoneSignInsState | null
  /** Why the state could not be read. */
  readonly unread: string | null
  readonly phoneName: string
  readonly busy: boolean
  readonly problem: string | null
  readonly onAllow: () => void
  readonly onCode: (code: string) => void
}) {
  const [code, setCode] = useState("")
  const title = <h3>Sign in another device</h3>
  if (!state) return <>{title}<p role="status">{unread ?? "No answer from our server yet."} This page looks again by itself.</p></>
  if (state.permission === "waiting") return <>
    {title}
    <p>Allow this phone to sign in other devices?</p>
    <p>You turned this on in a browser. A device that this phone signs in can use everything in your account.</p>
    <Problem text={problem} />
    <div className="dialog-actions"><button type="button" className="button-inverted" data-action="phone-sign-ins-allow" disabled={busy} onClick={onAllow}>Allow</button></div>
  </>
  if (state.permission === "off") return <>
    {title}
    <p>This phone may not sign in other devices yet.</p>
    <ol>
      <li>Open Chariox in a browser where you signed in the normal way.</li>
      <li>Go to Settings, Machines, Signed in with your phone.</li>
      <li>Next to “{phoneName} may not sign in other devices”, press Allow.</li>
    </ol>
  </>
  const submit = (event: FormEvent) => { event.preventDefault(); if (code.trim()) onCode(code.trim()) }
  return <form className="phone-sign-ins-sheet" onSubmit={submit} autoComplete="off">
    {title}
    <p>Only enter a code that you see on a screen in front of you. If someone sent it to you, stop here.</p>
    <input className="ui-input phone-sign-ins-code" aria-label="Code on the new device" value={code} maxLength={32} data-autofocus
      autoCapitalize="characters" autoCorrect="off" spellCheck={false} disabled={busy} onChange={event => setCode(event.target.value)} />
    <Problem text={problem} />
    <div className="dialog-actions"><button type="submit" className="button-inverted" data-action="phone-sign-in-continue" disabled={busy || !code.trim()}>Continue</button></div>
  </form>
})

const CompareStep = memo(function CompareStep({ waiting, busy, problem, onApprove, onRefuse }: {
  readonly waiting: WaitingDevice
  readonly busy: boolean
  readonly problem: string | null
  readonly onApprove: () => void
  readonly onRefuse: () => void
}) {
  const fact = (name: string, value: ReactNode, note?: string) => <><dt>{name}</dt><dd>{value}{note ? <small>{note}</small> : null}</dd></>
  return <>
    <h3>Is this your device?</h3>
    <p className="phone-sign-ins-code" data-phone-sign-in-code>{waiting.code}</p>
    <p>The same code must be on the new device.</p>
    <dl className="phone-sign-ins-facts">
      {fact("Device", waiting.device, "As the device says")}
      {fact("Place", place(waiting.place), waiting.place ? "From its internet address, can be off" : undefined)}
      {fact("Asked", formatRecentTimestamp(Date.parse(waiting.requested_at)))}
      {fact("Stays signed in", `${waiting.signed_in_for_days} days, or until you sign it out`)}
    </dl>
    <p>It can then use everything in your account.</p>
    <Problem text={problem} />
    <div className="dialog-actions">
      <button type="button" className="button-secondary" data-action="phone-sign-in-refuse" disabled={busy} onClick={onRefuse}>Refuse</button>
      <button type="button" className="button-inverted" data-action="phone-sign-in-approve" disabled={busy} onClick={onApprove}>Approve</button>
    </div>
  </>
})
