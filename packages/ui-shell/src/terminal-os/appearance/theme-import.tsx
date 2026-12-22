// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Import: a theme file from this computer or from a web address. The file is checked as
// the kernel's appearance tools check a theme (theme-check.ts); a file with any problem is not taken and each problem is named. A taken
// theme becomes active at once: one of the person's own themes, or, for a file of a built-in theme (an Export of it), that theme with the
// file's differences as the person's changes. Loaded on the first click of Import.
import { memo, useEffect, useRef, useState, type ComponentType, type KeyboardEvent } from "react"
import { createPortal } from "react-dom"
import type { PersonDocValue, PersonDocWrite, ResolvedPersonDoc } from "@chariox/terminal-domain"
import { lookKit, type ServiceId, type ThemeDocument, type Token } from "@chariox/terminal-os-model"
import { checkThemeDocumentWith } from "@chariox/terminal-os-model/dist/tokens/theme-check.js"

import { readThemeAddress, themeFileLimit } from "@chariox/ui-web-platform/theme-address"
import { ActionControl } from "../action-control.js"
import type { LookHost } from "@chariox/ui-web-platform/look-host"
import { Icon } from "../icon.js"
import { useChoiceMenu } from "../use-choice-menu.js"

export type ImportOutcome = { readonly taken: true } | { readonly taken: false; readonly source: string; readonly problems: readonly string[] }

const valueIn = (theme: ThemeDocument, token: Token): string | undefined =>
  token.service === null ? theme.tokens.global?.[token.name] : theme.tokens.services?.[token.service]?.[token.name.slice(lookKit.services[token.service].length)]

/** The writes that make a checked theme the person's active one, replacing what the document held for it (including under tombstoned ids). */
export function importWrites(
  document: ResolvedPersonDoc,
  theme: ThemeDocument,
  storedPaths?: (prefix: string) => readonly string[],
): readonly PersonDocWrite[] {
  const builtIn = lookKit.themes.find(each => each.id === theme.id)
  const overrides = document.appearance.overrides[theme.id] ?? {}
  if (builtIn) {
    // The file's differences from the built-in theme become the person's changes of it; earlier changes it does not make are cleared.
    const changed = new Map<string, string>()
    const collect = (values: Readonly<Record<string, string>> | undefined, prefix: string) => {
      for (const [key, value] of Object.entries(values ?? {})) {
        const token = lookKit.tokenByName(`${prefix}${key}`)
        if (token && value !== (valueIn(builtIn, token) ?? token.default)) changed.set(token.name, value)
      }
    }
    collect(theme.tokens.global, "")
    for (const [service, values] of Object.entries(theme.tokens.services ?? {})) collect(values, lookKit.services[service as ServiceId])
    const cleared = Object.keys(overrides).filter(name => !changed.has(name)).map(name => ({ path: `appearance.overrides.${theme.id}.${name}`, value: null }))
    return [...cleared, ...[...changed].map(([name, value]) => ({ path: `appearance.overrides.${theme.id}.${name}`, value })), { path: "appearance.active", value: theme.id }]
  }
  const held = document.themes[theme.id]
  const given: PersonDocValue[] = [
    ...Object.entries(theme.tokens.global ?? {}).map(([name, value]) => ({ path: `themes.${theme.id}.tokens.global.${name}`, value })),
    ...Object.entries(theme.tokens.services ?? {}).flatMap(([service, values]) => Object.entries(values).map(([name, value]) => ({ path: `themes.${theme.id}.tokens.services.${service}.${name}`, value }))),
  ]
  const written = new Set([`themes.${theme.id}.name`, `themes.${theme.id}.base`, ...given.map(entry => entry.path)])
  const stalePaths = new Set<string>([
    ...Object.keys(held?.tokens.global ?? {}).map(name => `themes.${theme.id}.tokens.global.${name}`),
    ...Object.entries(held?.tokens.services ?? {}).flatMap(([service, values]) => Object.keys(values).map(name => `themes.${theme.id}.tokens.services.${service}.${name}`)),
    // Clear stored tombstoned fields (tokens + assets) only when re-creating a non-live id; a live theme keeps its assets across file re-import.
    ...(!held && storedPaths ? storedPaths(`themes.${theme.id}.`) : []),
  ])
  const stale: PersonDocValue[] = [...stalePaths].filter(path => !written.has(path)).sort().map(path => ({ path, value: null }))
  return [
    { op: "add", path: `themes.${theme.id}` },
    { path: `themes.${theme.id}.name`, value: theme.name }, { path: `themes.${theme.id}.base`, value: theme.base }, ...given, ...stale,
    ...Object.keys(overrides).map(name => ({ path: `appearance.overrides.${theme.id}.${name}`, value: null })),
    { path: "appearance.active", value: theme.id },
  ]
}

/** Checks a theme file's text and, when it has no problem, makes it the active theme. */
export async function importThemeText(look: LookHost, source: string, text: string): Promise<ImportOutcome> {
  if (text.length > themeFileLimit) return { taken: false, source, problems: [`The file is ${Math.ceil(text.length / 1024)} KB; a theme file may be at most ${themeFileLimit / 1024} KB.`] }
  let value: unknown
  try { value = JSON.parse(text) } catch { return { taken: false, source, problems: ["The file is not a theme: it is not JSON."] } }
  const checked = checkThemeDocumentWith(value, lookKit)
  if (!checked.ok) return { taken: false, source, problems: checked.problems }
  const document = await look.document()
  await document.write((current, { storedPaths }) => importWrites(current, checked.document, storedPaths))
  return { taken: true }
}

const addressName = (address: string) => { try { return new URL(address).pathname.split("/").filter(Boolean).at(-1) ?? address } catch { return address } }

/** The Import menu: File… and Web address (a field in place in the same row). */
export const ImportMenu = memo(function ImportMenu({ anchor, look, phone = false, PhoneBack, onClose, onOutcome }: { readonly anchor: HTMLElement; readonly look: LookHost; readonly phone?: boolean; readonly PhoneBack?: ComponentType<{ readonly onBack: () => void }> | undefined; readonly onClose: () => void; readonly onOutcome: (outcome: ImportOutcome) => void }) {
  const panel = useRef<HTMLDivElement>(null)
  const file = useRef<HTMLInputElement>(null)
  const [address, setAddress] = useState<string | null>(null)
  useChoiceMenu(anchor, panel, onClose, address === null, "auto")
  const finish = (outcome: Promise<ImportOutcome>) => { onClose(); void outcome.then(onOutcome) }
  const readFile = (chosen: File | undefined) => { if (chosen) finish(chosen.text().then(text => importThemeText(look, chosen.name, text))) }
  const readAddress = (typed: string) => finish(readThemeAddress(typed).then(
    text => importThemeText(look, addressName(typed), text),
    (error: unknown) => ({ taken: false as const, source: addressName(typed), problems: [`The theme could not be read from ${typed}: ${error instanceof Error ? error.message : String(error)}.`] }),
  ))
  const keys = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter" && event.currentTarget.value.trim()) { event.preventDefault(); readAddress(event.currentTarget.value.trim()) }
  }
  // Esc in the address field cancels only the field (UI rule 5): taken before the menu's own Esc, which closes the menu.
  const editing = address !== null
  useEffect(() => {
    const view = anchor.ownerDocument.defaultView
    if (!editing || !view) return
    const escape = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape" || !(event.target as Element | null)?.matches?.("[data-import-address]")) return
      event.preventDefault()
      setAddress(null)
      panel.current?.focus()
    }
    view.addEventListener("keydown", escape, true)
    return () => view.removeEventListener("keydown", escape, true)
  }, [anchor, editing])
  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  return createPortal(<>
    {PhoneBack ? <PhoneBack onBack={onClose} /> : null}
    {phone ? <div className="appearance-phone-scrim" data-appearance-scrim onClick={event => { event.preventDefault(); event.stopPropagation(); onClose() }} /> : null}
    <div ref={panel} className={`provider-menu agent-option-submenu${address === null ? "" : " workflow-settings"}`} role="menu" tabIndex={-1} aria-label="Import a theme" data-import-menu>
      <div className="agent-option-choices">
        <ActionControl action="settings.theme"><button type="button" className="agent-option-choice" role="menuitem" data-import-from="file" onClick={() => file.current?.click()}><Icon name="paperclip" /><span>File…</span></button></ActionControl>
        {address === null
          ? <ActionControl action="settings.theme"><button type="button" className="agent-option-choice" role="menuitem" data-import-from="address" onClick={() => setAddress("")}><Icon name="browser" /><span>Web address</span></button></ActionControl>
          : phone
            ? <div className="appearance-import-address"><input autoFocus aria-label="Web address" placeholder="https://" data-import-address value={address} onChange={event => setAddress(event.target.value)} onKeyDown={keys} /><ActionControl action="settings.theme"><button type="button" className="workflow-settings-button" data-action="import-address-save" disabled={!address.trim()} onClick={() => { if (address.trim()) readAddress(address.trim()) }}>Save</button></ActionControl></div>
            : <input autoFocus aria-label="Web address" placeholder="https://" data-import-address value={address} onChange={event => setAddress(event.target.value)} onKeyDown={keys} />}
      </div>
      <input ref={file} type="file" accept=".chariox-theme,application/json" hidden data-import-file onChange={event => readFile(event.target.files?.[0])} />
    </div>
  </>, host)
})

export type OwnThemeAction = "rename" | "duplicate" | "export" | "delete"

/** Headerless overflow menu for an own theme card (row 929, UI rule 2: Esc & outside click dismiss). */
export const OwnThemeMenu = memo(function OwnThemeMenu({ anchor, themeName, phone = false, PhoneBack, onClose, onAction }: { readonly anchor: HTMLElement; readonly themeName: string; readonly phone?: boolean; readonly PhoneBack?: ComponentType<{ readonly onBack: () => void }> | undefined; readonly onClose: () => void; readonly onAction: (action: OwnThemeAction) => void }) {
  const panel = useRef<HTMLDivElement>(null)
  useChoiceMenu(anchor, panel, onClose, true, "auto")
  const run = (action: OwnThemeAction) => { onClose(); onAction(action) }
  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  // On a phone it is a bottom sheet like Import: System Back and a scrim tap close only the menu.
  return createPortal(<>
    {PhoneBack ? <PhoneBack onBack={onClose} /> : null}
    {phone ? <div className="appearance-phone-scrim" data-appearance-scrim onClick={event => { event.preventDefault(); event.stopPropagation(); onClose() }} /> : null}
    <div ref={panel} className="provider-menu agent-option-submenu" role="menu" aria-label={`Theme actions for ${themeName}`} data-own-theme-menu tabIndex={-1}>
      <div className="agent-option-choices">
        <button type="button" role="menuitem" className="agent-option-choice" data-own-theme-action="rename" onClick={() => run("rename")}>Rename</button>
        <button type="button" role="menuitem" className="agent-option-choice" data-own-theme-action="duplicate" onClick={() => run("duplicate")}>Duplicate</button>
        <button type="button" role="menuitem" className="agent-option-choice" data-own-theme-action="export" onClick={() => run("export")}>Export</button>
        <hr className="settings-window-rule" />
        <button type="button" role="menuitem" className="agent-option-choice" data-own-theme-action="delete" onClick={() => run("delete")}>Delete</button>
      </div>
    </div>
  </>, host)
})
