// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Appearance: the theme cards; the one last-change row; Customize (with the number of
// changes), Export (one click, its status in the row), Import, Reset look and Keyboard shortcuts; then the layout of this device kind, each
// field with its "this device only" toggle. Customize, Export and Import load their code on their first click.
import { OpenArea } from "../../design-system/OpenArea.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { TextField } from "../../design-system/TextField.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useLayoutEffect, useMemo, useRef, useState, type ComponentType, type KeyboardEvent } from "react"
import { personDocResource, type PersonDocRecord, type PersonDocDevice } from "@chariox/terminal-domain"
import { agentsPanelOf, defaultThemeId, formatShortcut, lookKit, themeColour, themes, type ThemeDocument } from "@chariox/terminal-os-model"
import { tokenValueFits } from "@chariox/terminal-os-model/dist/tokens/token-value.js"

import { ActionControl } from "../action-control.js"
import { useResource } from "../data/use-resource.js"
import { shownDock } from "../dock-apps.js"
import { Icon } from "../icon.js"
import { useKeyPlatform } from "../key-platform.js"
import type { LookHost } from "@chariox/ui-web-platform/look-host"
import { OptionChooser } from "../option-chooser.js"
import { reportUiError } from "../ui-error.js"
import { ensureHeadStyle, warmHeadStyle } from "../head-style.js"
import { AppearanceIcon } from "./appearance-icons.js"
import { AppearanceRow, LastChangeRow, useLastChange } from "./appearance-rows.js"
import { appearanceStyles } from "./appearance-styles.js"

warmHeadStyle("appearance-page", appearanceStyles)

export interface AppearanceServices {
  readonly look: LookHost
  readonly device: PersonDocDevice
  readonly onShortcuts: () => void
}

type ImportModule = typeof import("./theme-import.js")
type Refused = { readonly source: string; readonly problems: readonly string[] }

const clock = () => { const now = new Date(); return `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}` }

type PreviewPalette = { readonly line: string; readonly desktop: string; readonly ink: string; readonly panel: string; readonly pink: string }
const builtInThemeIds: ReadonlySet<string> = new Set(themes.map(theme => theme.id))
const defaultLightThemeName = themes.find(theme => theme.base === "light")?.name ?? "the default"
const builtInPreviewPalettes = new Map<string, PreviewPalette>(
  themes.map(theme => [theme.id, {
    line: themeColour(theme.id, "line"),
    desktop: themeColour(theme.id, "desktop"),
    ink: themeColour(theme.id, "ink"),
    panel: themeColour(theme.id, "panel"),
    pink: themeColour(theme.id, "pink"),
  }]),
)

/** The person's own themes (created or imported) as cards after the built-in ones, deterministically sorted by id (UI rule 4). */
function ownThemes(entries: PersonDocRecord["themes"] | undefined): readonly ThemeDocument[] {
  if (!entries) return []
  return Object.keys(entries).sort().flatMap(id => {
    const own = entries[id]!
    if (builtInThemeIds.has(id) || (own.base !== "light" && own.base !== "dark")) return []
    const global = Object.fromEntries(Object.entries(own.tokens.global).filter(([name, value]) => { const token = lookKit.tokenByName(name); return token?.service === null && tokenValueFits(token, value) })) as Record<string, string>
    return [{ schema: 1, id, name: own.name ?? id, base: own.base, tokens: { global } } as const]
  })
}

export const AppearancePage = memo(function AppearancePage({ services, onCustomize, phone = false, PhoneBack }: { readonly services: AppearanceServices; readonly onCustomize: () => void; readonly phone?: boolean; readonly PhoneBack?: ComponentType<{ readonly onBack: () => void }> | undefined }) {
  const { look, device } = services
  const platform = useKeyPlatform()
  const view = useResource(personDocResource, null, undefined)
  const record = view.state === "data" ? view.data : null
  // Before this browser has ever read the document no card is selected and nothing can be exported or reset.
  const active = record ? record.appearance.active ?? defaultThemeId : null
  const changes = record && active ? Object.keys(record.appearance.overrides[active] ?? {}).length : 0
  const last = useLastChange(look)
  const [exported, setExported] = useState<{ readonly name: string; readonly at: string } | null>(null)
  const [importing, setImporting] = useState<{ readonly module: ImportModule; readonly anchor: HTMLElement } | null>(null)
  const [refused, setRefused] = useState<Refused | null>(null)
  const [creating, setCreating] = useState(false)
  const [renaming, setRenaming] = useState<{ readonly id: string; readonly name: string } | null>(null)
  const [ownMenu, setOwnMenu] = useState<{ readonly id: string; readonly name: string; readonly anchor: HTMLElement; readonly module: ImportModule } | null>(null)
  const file = `${active ?? defaultThemeId}.chariox-theme`
  const chooseTheme = (id: string) => { look.document().then(document => document.set([{ path: "appearance.active", value: id }])).catch(error => reportUiError("appearance.theme", error)) }
  const exportTheme = () => {
    if (!record) return
    import("./theme-export.js").then(module => setExported({ name: module.exportTheme(record), at: clock() }), error => reportUiError("appearance.export", error))
  }
  const openImport = (anchor: HTMLElement) => {
    if (importing) { setImporting(null); return }
    import("./theme-import.js").then(module => setImporting({ module, anchor }), error => reportUiError("appearance.import", error))
  }
  const openOwnMenu = (id: string, name: string, anchor: HTMLElement) => {
    if (ownMenu?.id === id) { setOwnMenu(null); return }
    import("./theme-import.js").then(module => setOwnMenu({ id, name, anchor, module }), error => reportUiError("appearance.own-menu", error))
  }
  const createOwn = (name: string) => {
    setCreating(false)
    if (!record || !name.trim()) return
    import("./appearance-resets.js")
      .then(module => module.createThemeFromCurrent(look, name))
      .catch(error => reportUiError("appearance.create-theme", error))
  }
  const saveRename = (id: string, name: string) => {
    setRenaming(null)
    if (!name.trim()) return
    import("./appearance-resets.js")
      .then(module => module.renameOwnTheme(look, id, name))
      .catch(error => reportUiError("appearance.rename-theme", error))
  }
  const runOwnAction = (id: string, name: string, action: "rename" | "duplicate" | "export" | "delete") => {
    if (!record) return
    if (action === "rename") { setCreating(false); setRenaming({ id, name }); return }
    if (action === "export") {
      import("./theme-export.js").then(module => {
        const exportedFile = module.exportOwnTheme(record, id)
        if (exportedFile) setExported({ name: exportedFile, at: clock() })
      }, error => reportUiError("appearance.own-export", error))
      return
    }
    import("./appearance-resets.js").then(module => {
      if (action === "duplicate") return module.duplicateOwnTheme(look, id)
      module.deleteOwnTheme(look, record, id)
    }).catch(error => reportUiError(`appearance.own-${action}`, error))
  }
  const resetLook = (anchor: HTMLElement) => {
    if (!record) return
    const dark = anchor.ownerDocument.defaultView?.matchMedia("(prefers-color-scheme: dark)").matches ?? false
    const defaultId = lookKit.themes.find(theme => theme.base === (dark ? "dark" : "light"))!.id
    import("./appearance-resets.js").then(resets => resets.resetLook(look, record, defaultId), error => reportUiError("appearance.reset-look", error))
  }
  const keys = useMemo(() => formatShortcut(platform === "mac" ? "Alt+Shift+Meta+Backspace" : "Alt+Shift+Backspace", platform, "compact").replace("Backspace", "⌫"), [platform])
  const { cards, ownIds, palettes } = useMemo(() => {
    const own = ownThemes(record?.themes)
    const nextCards = [...themes, ...own]
    const nextOwnIds = new Set<string>()
    const nextPalettes = new Map<string, PreviewPalette>(builtInPreviewPalettes)
    for (const theme of own) {
      nextOwnIds.add(theme.id)
      nextPalettes.set(theme.id, {
        line: lookKit.resolvedTokenValue(theme, "line"),
        desktop: lookKit.resolvedTokenValue(theme, "desktop"),
        ink: lookKit.resolvedTokenValue(theme, "ink"),
        panel: lookKit.resolvedTokenValue(theme, "panel"),
        pink: lookKit.resolvedTokenValue(theme, "pink"),
      })
    }
    return { cards: nextCards, ownIds: nextOwnIds, palettes: nextPalettes }
  }, [record?.themes])
  const root = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    ensureHeadStyle(root.current?.ownerDocument, "appearance-page", appearanceStyles)
  }, [])
  return (
    <div ref={root} className="settings-window workflow-settings appearance-page" data-appearance-page>
      <h3 className="settings-window-section" data-owner-view-row>Appearance</h3>
      <div className="theme-card-grid" role="radiogroup" aria-label="Theme">
        {cards.map(theme => {
          const isOwn = ownIds.has(theme.id)
          if (isOwn && renaming?.id === theme.id) {
            return <InlineThemeCard key={theme.id} initial={renaming.name} placeholder="Theme name" inputAttr="data-rename-theme-name" cancelAttr="cancel-rename-theme" saveAttr="save-rename-theme" onCancel={() => setRenaming(null)} onSave={name => saveRename(theme.id, name)} />
          }
          const palette = palettes.get(theme.id)!
          const preview = (
            <span className="theme-preview" style={{ borderColor: palette.line, background: palette.desktop, color: palette.ink }}>
              <span className="theme-preview-bar" style={{ borderColor: palette.line, background: palette.panel }} />
              <span className="theme-preview-panes">
                <span className="theme-preview-pane" style={{ borderColor: palette.line, background: palette.panel }} />
                <span className="theme-preview-pane" style={{ borderColor: palette.line, background: palette.panel }} />
                <span className="theme-preview-pill" style={{ background: palette.pink }} />
              </span>
            </span>
          )
          if (!isOwn) {
            return (
              <ActionControl key={theme.id} action="settings.theme"><OpenArea className={`theme-card${active === theme.id ? " selected" : ""}`} role="radio" aria-checked={active === theme.id} data-theme-card={theme.id} onClick={() => chooseTheme(theme.id)}>
                {preview}
                <span className="theme-card-name" data-owner-view-row>{theme.name}</span>
              </OpenArea></ActionControl>
            )
          }
          return (
            <div key={theme.id} className={`theme-card${active === theme.id ? " selected" : ""}`} role="radio" aria-checked={active === theme.id} tabIndex={0} data-theme-card={theme.id} onClick={() => chooseTheme(theme.id)} onKeyDown={event => { if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); chooseTheme(theme.id) } }}>
              {preview}
              <span className="theme-card-foot">
                <span className="theme-card-name" data-owner-view-row>{theme.name}</span>
                <small className="theme-card-badge">Own</small>
                <ActionControl action="settings.theme"><button type="button" className="theme-card-menu" data-theme-menu={theme.id} aria-haspopup="menu" aria-expanded={ownMenu?.id === theme.id} aria-label={`Theme actions for ${theme.name}`} onClick={event => { event.stopPropagation(); openOwnMenu(theme.id, theme.name, event.currentTarget) }}>⋯</button></ActionControl>
              </span>
            </div>
          )
        })}
        {creating
          ? <InlineThemeCard initial="" placeholder="New theme name" inputAttr="data-new-theme-name" cancelAttr="cancel-new-theme" saveAttr="save-new-theme" onCancel={() => setCreating(false)} onSave={createOwn} />
          : <ActionControl action="settings.theme"><OpenArea className="theme-card theme-card-new" data-action="new-theme" disabled={!record} onClick={() => { setRenaming(null); setCreating(true) }}>
            <span className="theme-card-new-preview" aria-hidden="true">+</span>
            <span className="theme-card-name">New theme</span>
          </OpenArea></ActionControl>}
      </div>
      {ownMenu ? <ownMenu.module.OwnThemeMenu anchor={ownMenu.anchor} themeName={ownMenu.name} phone={phone} PhoneBack={PhoneBack} onClose={() => setOwnMenu(null)} onAction={action => runOwnAction(ownMenu.id, ownMenu.name, action)} /> : null}
      <LastChangeRow last={last} look={look} />
      <hr className="settings-window-rule" />
      <ActionControl action="settings.theme"><NavRowButton className="nav-row-primary" data-action="customize" disabled={!record} onClick={onCustomize}><AppearanceIcon name="sliders" /><span data-owner-view-row>Customize</span>{changes > 0 ? <small className="nav-row-count">{changes}</small> : null}<Icon name="chevron" /></NavRowButton></ActionControl>
      <ActionControl action="settings.theme"><NavRowButton className="nav-row-primary" data-action="export-theme" disabled={!record} data-tooltip={`Export ${cards.find(theme => theme.id === active)?.name ?? "the theme"} with your changes: colours, type, sizes and fonts`} onClick={exportTheme}><Icon name="upload" /><span data-owner-view-row>Export</span><small className="nav-row-count">{exported ? `Exported ${exported.name} · ${exported.at}` : file}</small></NavRowButton></ActionControl>
      <ActionControl action="settings.theme"><NavRowButton className="nav-row-primary" data-action="import-theme" aria-haspopup="menu" aria-expanded={importing !== null} data-tooltip="Import a theme" onClick={event => openImport(event.currentTarget)}><Icon name="download" /><span data-owner-view-row>Import</span><Icon name="chevron" /></NavRowButton></ActionControl>
      {importing ? <importing.module.ImportMenu anchor={importing.anchor} look={look} phone={phone} PhoneBack={PhoneBack} onClose={() => setImporting(null)} onOutcome={outcome => setRefused(outcome.taken ? null : outcome)} /> : null}
      {refused ? <>
        <div className="settings-kernel-inventory" data-import-refused>
          <AppearanceRow name={refused.source} sub={`Not imported · ${refused.problems.length} ${refused.problems.length === 1 ? "problem" : "problems"}`} trail={<ActionControl action="settings.theme"><button type="button" className="workflow-settings-button" data-action="dismiss-import" onClick={() => setRefused(null)}>Dismiss</button></ActionControl>} />
        </div>
        <div>{refused.problems.map(problem => <p key={problem} className="workflow-settings-notice error">{problem}</p>)}</div>
      </> : null}
      <ActionControl action="settings.theme"><NavRowButton className="nav-row-primary" data-action="reset-look" disabled={!record} data-tooltip={`Reset the look to ${defaultLightThemeName}`} onClick={event => resetLook(event.currentTarget)}><AppearanceIcon name="reset" /><span data-owner-view-row>Reset</span><small className="nav-row-count">{keys}</small></NavRowButton></ActionControl>
      <ActionControl action="shortcuts.open"><NavRowButton className="nav-row-primary" data-action="shortcuts" onClick={services.onShortcuts}><Icon name="keyboard" /><span data-owner-view-row>Keyboard shortcuts</span><Icon name="chevron" /></NavRowButton></ActionControl>
      <hr className="settings-window-rule" />
      <LayoutRows record={record} device={device} look={look} />
    </div>
  )
})

/** Inline card editor for creating a new own theme or renaming an existing one (UI rule 5: Enter saves, Esc cancels only the field). */
const InlineThemeCard = memo(function InlineThemeCard({
  initial,
  placeholder,
  inputAttr,
  cancelAttr,
  saveAttr,
  onCancel,
  onSave,
}: {
  readonly initial: string
  readonly placeholder: string
  readonly inputAttr: "data-new-theme-name" | "data-rename-theme-name"
  readonly cancelAttr: string
  readonly saveAttr: string
  readonly onCancel: () => void
  readonly onSave: (name: string) => void
}) {
  const [draft, setDraft] = useState(initial)
  const submit = () => {
    const trimmed = draft.trim()
    if (trimmed) onSave(trimmed)
  }
  const onWrapperKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onCancel() }
  }
  const keys = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") { event.preventDefault(); event.stopPropagation(); submit() }
  }
  const inputProps = { [inputAttr]: "" }
  return (
    <div className="theme-card-inline" onKeyDown={onWrapperKey}>
      <TextField autoFocus {...inputProps} aria-label={placeholder} placeholder={placeholder} value={draft} onChange={event => setDraft(event.target.value)} onKeyDown={keys} />
      <div className="dialog-actions">
        <ActionButton kind="secondary" data-action={cancelAttr} onClick={onCancel}>Cancel</ActionButton>
        <ActionButton kind="inverted" data-action={saveAttr} disabled={!draft.trim()} onClick={submit}>Save</ActionButton>
      </div>
    </div>
  )
})

const phoneDock = "layout.phone.dock"
type LayoutField = "dockHidden" | "panelWidth" | "panelPinned"
const layoutRows: readonly { readonly field: LayoutField; readonly label: string; readonly choices: readonly { readonly value: string; readonly label: string }[] }[] = [
  { field: "dockHidden", label: "Dock", choices: [{ value: "false", label: "Shown" }, { value: "true", label: "Hidden" }] },
  { field: "panelWidth", label: "Agents panel width", choices: [{ value: "compact", label: "Compact" }, { value: "expanded", label: "Extended" }] },
  { field: "panelPinned", label: "Agents panel pinned", choices: [{ value: "true", label: "On" }, { value: "false", label: "Off" }] },
]

/**
 * The dock's and the agents panel's choices of this device kind's section, each with its "this device only" toggle. A phone has no agents
 * panel to lay out and always shows its Dock, so it lists the Dock's apps alone: kept on this phone, or shared by every phone.
 */
const LayoutRows = memo(function LayoutRows({ record, device, look }: { readonly record: PersonDocRecord | null; readonly device: PersonDocDevice; readonly look: LookHost }) {
  const [open, setOpen] = useState<{ readonly field: LayoutField; readonly anchor: HTMLElement } | null>(null)
  const section = record?.layout[device] ?? null
  const panel = agentsPanelOf(section)
  const current: Readonly<Record<LayoutField, string>> = { dockHidden: String(section?.dockHidden === true), panelWidth: panel.width, panelPinned: String(panel.pinned) }
  const choose = (field: LayoutField, value: string) => {
    setOpen(null)
    look.changeLayout({ kind: "field", device, field, value: field === "panelWidth" ? value : value === "true" })
  }
  const deviceOnlySet = useMemo(() => new Set(record?.deviceOnly ?? []), [record?.deviceOnly])
  const openRow = open ? layoutRows.find(row => row.field === open.field) ?? null : null
  const keepHere = (path: string, on: boolean) => { look.document().then(document => document.deviceOnly(path, on)).catch(error => reportUiError("appearance.device-only", error)) }
  const deviceOnlyToggle = (path: string, here: boolean) => <ToolbarButton className={`agents-tool${here ? " on" : ""}`} data-device-only aria-pressed={here} label="This device only" data-tooltip="This device only" disabled={!record} onClick={() => keepHere(path, !here)}><Icon name="desktop" /></ToolbarButton>
  if (device === "phone") {
    const here = record?.deviceOnly.includes(phoneDock) ?? false
    const apps = shownDock(section).kept.length
    return <>
      <h3 className="settings-window-section" data-owner-view-row>Layout on phones</h3>
      <div className="settings-kernel-inventory">
        <AppearanceRow data-layout-field="dock" name="Dock" sub={here ? "This device only" : "All phones"} value={`${apps} ${apps === 1 ? "app" : "apps"}`} trail={deviceOnlyToggle(phoneDock, here)} />
      </div>
    </>
  }
  return <>
    <h3 className="settings-window-section" data-owner-view-row>Layout on desktops</h3>
    <div className="settings-kernel-inventory">
      {layoutRows.map(row => {
        const path = `layout.${device}.${row.field}`
        const here = deviceOnlySet.has(path)
        const chosen = row.choices.find(choice => choice.value === current[row.field]) ?? row.choices[0]!
        const layoutAction = row.field === "dockHidden" ? "dock.hide" : row.field === "panelWidth" ? "panel.width" : "panel.pin"
        return <AppearanceRow key={row.field} data-layout-field={row.field} name={row.label} sub={here ? "This device only" : "All devices"}
          value={<ActionControl action={layoutAction}><button type="button" className="workflow-settings-button" data-layout-value aria-haspopup="menu" aria-expanded={open?.field === row.field} disabled={!record} onClick={event => setOpen(open?.field === row.field ? null : { field: row.field, anchor: event.currentTarget })}><span>{chosen.label}</span><Icon name="down" /></button></ActionControl>}
          trail={<ActionControl action={layoutAction}>{deviceOnlyToggle(path, here)}</ActionControl>} />
      })}
    </div>
    {open && openRow ? <OptionChooser anchor={open.anchor} label={openRow.label} choices={openRow.choices} selected={current[open.field]} onClose={() => setOpen(null)} onChoose={value => choose(open.field, value)} /> : null}
  </>
})
