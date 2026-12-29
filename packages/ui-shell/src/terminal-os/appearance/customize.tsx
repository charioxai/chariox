// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Appearance > Customize: the tree (Everything and the registry's services) in place of
// Settings' section list, and the chosen node's tokens as rows: label, token name, value, Reset. A colour opens the colour picker, a font
// the font list drawn in each font, every other value turns into a field in place. Each change is written to the person document at once
// and shows live; every reset leaves the one last-change row. Loaded on the first click of Customize.
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { TextField } from "../../design-system/TextField.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { Fragment, memo, useEffect, useMemo, useRef, useState, type ComponentType, type KeyboardEvent, type MutableRefObject } from "react"
import { useHeadStyle, warmHeadStyle } from "../head-style.js"
import { personDocResource, type PersonDocRecord } from "@chariox/terminal-domain"
import type { ThemeDocument, Token } from "@chariox/terminal-os-model"
import { tokenDescriptions } from "@chariox/terminal-os-model/dist/tokens/descriptions.js"
import { tokenValueFits } from "@chariox/terminal-os-model/dist/tokens/token-value.js"

import { ActionControl } from "../action-control.js"
import { useResource } from "../data/use-resource.js"
import { Icon } from "../icon.js"
import type { LookHost } from "@chariox/ui-web-platform/look-host"
import type { OptionChooser } from "../option-chooser.js"
import { reportUiError } from "../ui-error.js"
import { scrollIntoContainer } from "../scroll-in-container.js"
import { AppearanceIcon } from "./appearance-icons.js"
import { AppearanceRow, LastChangeRow, useLastChange } from "./appearance-rows.js"
import { createThemeFromCurrent, isBuiltInTheme, resetTokens } from "./appearance-resets.js"
import { appearanceStyles } from "./appearance-styles.js"
import { overridesOf, overrideWrites, paintedTheme, tokenShown, type TokenShown } from "./appearance-values.js"
import { ColourPicker } from "./colour-picker.js"
import { customizeStyles } from "./customize-styles.js"
import { PickFromScreen } from "./pick-from-screen.js"

warmHeadStyle("appearance-customize", customizeStyles)
import { customizeNodes, nodeOf, type CustomizeNode } from "./token-rows.js"

const nodeByIdMap = new Map<string, CustomizeNode>(customizeNodes.map(node => [node.id, node]))
const tokenNamesByNode = new Map<string, ReadonlySet<string>>(
  customizeNodes.map(node => [node.id, new Set(node.groups.flatMap(group => group.tokens.map(row => row.token.name)))]),
)

const nodeById = (id: string): CustomizeNode => nodeByIdMap.get(id) ?? customizeNodes[0]!

/** The person's changes in a node: Everything's own tokens, or a service's. */
const changedIn = (record: PersonDocRecord, node: CustomizeNode) => {
  const names = tokenNamesByNode.get(node.id)
  if (!names) return []
  return Object.keys(overridesOf(record)).filter(name => names.has(name))
}

const usePersonDoc = () => { const view = useResource(personDocResource, null, undefined); return view.state === "data" ? view.data : null }

const NodeIcon = memo(function NodeIcon({ node }: { readonly node: CustomizeNode }) {
  return node.icon === "layers" ? <AppearanceIcon name="layers" /> : <Icon name={node.icon} />
})

export const CustomizeTree = memo(function CustomizeTree({ node, onNode, onBack, phone = false }: { readonly look: LookHost; readonly node: string; readonly onNode: (node: string) => void; readonly onBack: () => void; readonly phone?: boolean }) {
  useHeadStyle("appearance-customize", customizeStyles)
  const record = usePersonDoc()
  return <nav className="inner-panel-tabs" aria-label="Appearance" data-customize-tree>
    {phone ? null : <div className="nav-row-action"><ActionControl action="settings.open"><NavRowButton className="nav-row-primary" data-action="appearance-back" onClick={onBack}><AppearanceIcon name="back" /><span>Appearance</span></NavRowButton></ActionControl></div>}
    {customizeNodes.map(each => {
      const count = record ? changedIn(record, each).length : 0
      return <div key={each.id} className="nav-row-action">
        <ActionControl action="settings.theme"><NavRowButton className={`nav-row-primary${node === each.id ? " active" : ""}`} data-customize-node={each.id} aria-current={node === each.id ? "true" : undefined} onClick={() => onNode(each.id)}><NodeIcon node={each} /><span>{each.label}</span>{count > 0 ? <small className="nav-row-count">{count}</small> : null}{phone ? <Icon name="chevron" /> : null}</NavRowButton></ActionControl>
      </div>
    })}
  </nav>
})

/** Writes the active theme's overrides (null clears one) through the person-doc client. */
const writeOverrides = (look: LookHost, values: Readonly<Record<string, string | null>>) =>
  look.document().then(document => document.set(current => overrideWrites(current, values))).catch(error => reportUiError("appearance.customize.write", error))

const fonts = [
  { value: "\"Instrument Sans\", \"Avenir Next\", sans-serif", label: "Instrument Sans" },
  { value: "system-ui, sans-serif", label: "System" },
  { value: "\"Helvetica Neue\", Arial, sans-serif", label: "Helvetica Neue" },
  { value: "Georgia, serif", label: "Georgia" },
  { value: "\"Times New Roman\", serif", label: "Times New Roman" },
  { value: "\"Courier New\", monospace", label: "Courier New" },
  { value: "ui-monospace, monospace", label: "Monospace" },
]
const firstFamily = (list: string) => list.split(",")[0]!.trim().replace(/^["']|["']$/g, "")

type Open = { readonly name: string; readonly kind: "colour" | "font"; readonly anchor: HTMLElement } | { readonly name: string; readonly kind: "field" }

/**
 * `Chooser` is the shell's choice list (option-chooser.tsx), handed in by Settings: imported here it would pull that module out of the
 * first load's shared chunk into one of its own.
 */
export const CustomizePage = memo(function CustomizePage({ look, node, onNode, Chooser, phone = false, PhoneBack }: { readonly look: LookHost; readonly node: string; readonly onNode: (node: string) => void; readonly Chooser: typeof OptionChooser; readonly phone?: boolean; readonly PhoneBack?: ComponentType<{ readonly onBack: () => void }> | undefined }) {
  const record = usePersonDoc()
  const last = useLastChange(look)
  const [open, setOpen] = useState<Open | null>(null)
  const [picking, setPicking] = useState(false)
  const [picked, setPicked] = useState<string | null>(null)
  const page = useRef<HTMLDivElement>(null)
  const shownNode = nodeById(node)
  // A part picked on the screen opens its row: scrolled to, its value focused.
  useEffect(() => {
    if (!picked) return
    const host = page.current
    if (!host || host.ownerDocument.visibilityState === "hidden" || host.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) {
      setPicked(null)
      return
    }
    const value = host.querySelector<HTMLElement>(`[data-token='${picked}'] [data-token-value]`)
    if (value) {
      scrollIntoContainer(value, { block: "center" })
      value.focus({ preventScroll: true })
    }
    setPicked(null)
  }, [picked, node])
  useHeadStyle("appearance-page", appearanceStyles)
  useHeadStyle("appearance-customize", customizeStyles)
  const painted = useMemo(() => record ? paintedTheme(record) : null, [record])
  const allChanged = useMemo(() => record ? Object.keys(overridesOf(record)) : [], [record])
  const changed = useMemo(() => record ? changedIn(record, shownNode) : [], [record, shownNode])
  if (!record || !painted) return null
  const isBuiltIn = isBuiltInTheme(painted.id)
  const resetNode = () => resetTokens(look, record, shownNode.id === "everything" ? allChanged : changed, shownNode.id === "everything" ? "Reset everything" : `Reset ${shownNode.label}`)
  const pick = (token: Token) => { setPicking(false); onNode(nodeOf(token)); setPicked(token.name) }
  return (
    <div ref={page} className="settings-window workflow-settings appearance-page customize-page" data-customize-page>
      {phone ? <span hidden data-phone-service-subtitle>{shownNode.label}</span> : null}
      <div className="settings-kernel settings-kernel-management-row appearance-row customize-title" data-customize-title>
        <h3 className="settings-window-section kernel-choice-name">{shownNode.label}</h3>
        <span className="appearance-value"><ActionControl action="settings.theme"><ActionButton kind="secondary" className="customize-pick-button" data-action="pick-from-screen" aria-pressed={picking} onClick={() => setPicking(!picking)}>Pick from screen</ActionButton></ActionControl></span>
        <span className="appearance-trail"><ActionControl action="settings.theme"><ActionButton kind="secondary" data-action="reset-node" disabled={(shownNode.id === "everything" ? allChanged.length : changed.length) === 0} data-tooltip={shownNode.id === "everything" ? "Reset everything" : `Reset ${shownNode.label}`} onClick={resetNode}>Reset</ActionButton></ActionControl></span>
      </div>
      {isBuiltIn ? <SaveAsNewBar look={look} themeName={painted.name} /> : null}
      <LastChangeRow last={last} look={look} />
      {shownNode.groups.map(group => <Fragment key={group.label}>
        <h3 className="settings-window-section">{group.label}</h3>
        <div className="settings-kernel-inventory">
          {group.tokens.map(({ token, label }) => <TokenRow key={token.name} Chooser={Chooser} look={look} record={record} painted={painted} token={token} label={label} shown={tokenShown(record, painted, token)} open={open?.name === token.name ? open : null} onOpen={setOpen} phone={phone} PhoneBack={PhoneBack} />)}
        </div>
      </Fragment>)}
      {picking ? <PickFromScreen phone={phone} PhoneBack={PhoneBack} onPick={pick} onCancel={() => setPicking(false)} /> : null}
    </div>
  )
})

const TokenRow = memo(function TokenRow({ Chooser, look, record, painted, token, label, shown, open, onOpen, phone, PhoneBack }: { readonly Chooser: typeof OptionChooser; readonly look: LookHost; readonly record: PersonDocRecord; readonly painted: ThemeDocument; readonly token: Token; readonly label: string; readonly shown: TokenShown; readonly open: Open | null; readonly onOpen: (open: Open | null) => void; readonly phone: boolean; readonly PhoneBack?: ComponentType<{ readonly onBack: () => void }> | undefined }) {
  const submitRef = useRef<(() => void) | null>(null)
  const write = (value: string) => { onOpen(null); void writeOverrides(look, { [token.name]: value }) }
  const text = shown.follows.length > 0 ? <small>{shown.follows.join(" + ")}</small> : <span>{token.type === "font" ? firstFamily(shown.value) : shown.value}</span>
  const value = open?.kind === "field"
    ? <TokenField token={token} label={label} initial={shown.value} submitRef={submitRef} onDone={value => value === null ? onOpen(null) : write(value)} />
    : <ActionControl action="settings.theme"><button type="button" className="workflow-settings-button" data-token-value aria-haspopup={token.type === "colour" ? "dialog" : token.type === "font" ? "menu" : undefined} aria-expanded={token.type === "colour" || token.type === "font" ? open !== null : undefined}
      onClick={event => onOpen(open ? null : token.type === "colour" || token.type === "font" ? { name: token.name, kind: token.type, anchor: event.currentTarget } : { name: token.name, kind: "field" })}>
      {token.type === "colour" ? <span className="customize-swatch" style={{ background: shown.resolved }} /> : null}
      {token.type === "font" ? <span className="customize-font" style={{ "--ui-font": shown.value } as React.CSSProperties}>{text}</span> : text}
      {token.type === "font" ? <Icon name="down" /> : null}
    </button></ActionControl>
  const trail = phone && open?.kind === "field"
    ? <ActionControl action="settings.theme"><button type="button" className="workflow-settings-button" data-action="save-token" onPointerDown={event => event.preventDefault()} onMouseDown={event => event.preventDefault()} onClick={() => submitRef.current?.()}>Save</button></ActionControl>
    : shown.overridden ? <ActionControl action="settings.theme"><button type="button" className="workflow-settings-button" data-action="reset-token" onClick={() => resetTokens(look, record, [token.name], `Reset ${label}`)}>Reset</button></ActionControl> : null
  return <>
    <AppearanceRow data-token={token.name} name={label} sub={token.name} tooltip={tokenDescriptions[token.name]} value={value} trail={trail} />
    {open?.kind === "colour" ? <ColourPicker anchor={open.anchor} theme={painted} value={shown.resolved} phone={phone} PhoneBack={PhoneBack} onPick={value => void writeOverrides(look, { [token.name]: value })} onClose={() => onOpen(null)} /> : null}
    {open?.kind === "font" ? <Chooser anchor={open.anchor} label={label} choices={fonts} selected={shown.value} renderLabel={choice => <span className="customize-font" style={{ "--ui-font": choice.value } as React.CSSProperties}>{choice.label}</span>} onClose={() => onOpen(null)} onChoose={write} /> : null}
  </>
})

/** A value edited in place, in the value's own slot: Enter confirms a value of the token's type, Esc cancels only this field. */
const TokenField = memo(function TokenField({ token, label, initial, submitRef, onDone }: { readonly token: Token; readonly label: string; readonly initial: string; readonly submitRef: MutableRefObject<(() => void) | null>; readonly onDone: (value: string | null) => void }) {
  const [draft, setDraft] = useState(initial)
  const [wrong, setWrong] = useState(false)
  const submit = () => {
    const value = draft.trim()
    if (value === initial) onDone(null)
    else if (tokenValueFits(token, value)) onDone(value)
    else setWrong(true)
  }
  submitRef.current = submit
  const keys = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onDone(null) }
    if (event.key !== "Enter") return
    event.preventDefault()
    submit()
  }
  return <input autoFocus data-token-field aria-label={label} aria-invalid={wrong || undefined} value={draft} onChange={event => { setDraft(event.target.value); setWrong(false) }} onKeyDown={keys} onBlur={event => { if (!(event.relatedTarget as Element | null)?.closest("[data-action='save-token']")) onDone(null) }} />
})

/** Inline bar for saving the active built-in theme (and its changes) as a new own theme while keeping the built-in clean. */
const SaveAsNewBar = memo(function SaveAsNewBar({ look, themeName }: { readonly look: LookHost; readonly themeName: string }) {
  const [open, setOpen] = useState(false)
  const [draft, setDraft] = useState("")
  const close = () => { setOpen(false); setDraft("") }
  const submit = () => {
    const trimmed = draft.trim()
    if (!trimmed) return
    close()
    createThemeFromCurrent(look, trimmed, { clearBuiltInOverrides: true })
      .catch(error => reportUiError("appearance.save-as-new", error))
  }
  const onWrapperKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (open && event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close() }
  }
  const keys = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") { event.preventDefault(); event.stopPropagation(); submit() }
  }
  return (
    <div className="settings-kernel settings-kernel-management-row appearance-row customize-save-as" data-save-as-new-bar onKeyDown={onWrapperKey}>
      {open ? <>
        <TextField autoFocus data-save-as-name aria-label="New theme name" placeholder="New theme name" value={draft} onChange={event => setDraft(event.target.value)} onKeyDown={keys} />
        <span className="dialog-actions">
          <ActionButton kind="secondary" data-action="cancel-save-as" onClick={close}>Cancel</ActionButton>
          <ActionButton kind="inverted" data-action="confirm-save-as" disabled={!draft.trim()} onClick={submit}>Save</ActionButton>
        </span>
      </> : <>
        <span className="kernel-choice-name"><span>{themeName}</span><small>Built-in theme</small></span>
        <ActionButton kind="secondary" data-action="save-as-new-theme" onClick={() => setOpen(true)}>Save as new</ActionButton>
      </>}
    </div>
  )
})
