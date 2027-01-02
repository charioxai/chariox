// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1264: System bar & phone bar speaker indicator when Room Browser audio is playing, with 1-click mute and jump-to-desk.
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"

import type { LocatedAudibleSource } from "./browser-audio.js"
import { ensureHeadStyle, warmHeadStyle } from "./head-style.js"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"

const browserAudioIndicatorStyles = `
.terminal-os .browser-audio-pill { position: relative; display: inline-flex; flex: 0 1 auto; min-width: 0; max-width: calc(var(--px) * 240); height: calc(var(--px) * 26); align-items: center; border: var(--rule); border-color: color-mix(in srgb, var(--accent) 42%, var(--line)); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--accent) 12%, var(--panel)); color: var(--ink); overflow: hidden; }
.terminal-os .browser-audio-pill.hidden-desk { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 18%, var(--panel)); }
.terminal-os .browser-audio-pill.compact { max-width: calc(var(--px) * 32); height: calc(var(--px) * 28); }
.terminal-os .browser-audio-pill-main { display: inline-flex; min-width: 0; height: 100%; align-items: center; gap: calc(var(--px) * 5); padding: 0 calc(var(--px) * 7) 0 var(--density-pad-inline); border: 0; background: transparent; color: inherit; font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .browser-audio-pill.compact .browser-audio-pill-main { width: calc(var(--px) * 28); padding: 0; justify-content: center; }
.terminal-os .browser-audio-pill-main:hover { background: color-mix(in srgb, var(--accent) 14%, transparent); }
.terminal-os .browser-audio-icon { display: inline-grid; flex: none; place-items: center; color: var(--accent); }
.terminal-os .browser-audio-icon .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); }
.terminal-os .browser-audio-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 550; }
.terminal-os .browser-audio-pill-mute { display: inline-grid; flex: none; width: calc(var(--px) * 26); height: 100%; padding: 0; border: 0; border-left: var(--rule); border-left-color: color-mix(in srgb, var(--accent) 28%, var(--line)); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); place-items: center; }
.terminal-os .browser-audio-pill-mute:hover { background: color-mix(in srgb, var(--accent) 18%, transparent); color: var(--ink); }
.terminal-os .browser-audio-pill-mute .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); }
.terminal-os .browser-audio-menu-list { display: grid; gap: var(--density-pad-block); }
.terminal-os .browser-audio-menu-row { display: flex; align-items: center; gap: calc(var(--px) * 6); padding: var(--density-pad-block); border-radius: var(--density-radius); }
.terminal-os .browser-audio-menu-row:hover { background: var(--panel); }
.terminal-os .browser-audio-menu-show { display: flex; flex: 1; min-width: 0; align-items: center; gap: var(--density-gap); padding: var(--density-pad-block); border: 0; background: transparent; color: var(--ink); text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .browser-audio-row-icon { display: inline-grid; flex: none; width: calc(var(--px) * 22); height: calc(var(--px) * 22); place-items: center; border-radius: 50%; background: color-mix(in srgb, var(--accent) 14%, transparent); color: var(--accent); }
.terminal-os .browser-audio-row-icon .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); }
.terminal-os .browser-audio-row-copy { display: grid; min-width: 0; gap: var(--px); }
.terminal-os .browser-audio-row-copy strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 550; }
.terminal-os .browser-audio-row-copy small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--muted); }
.terminal-os .browser-audio-menu-mute { display: inline-flex; flex: none; align-items: center; gap: var(--density-pad-block); height: calc(var(--px) * 26); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .browser-audio-menu-mute:hover { border-color: var(--accent); background: var(--surface-selected); }
.terminal-os .browser-audio-menu-mute .icon, .terminal-os .browser-audio-menu-mute-all .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); }
.terminal-os .browser-audio-menu-mute-all { display: flex; width: 100%; align-items: center; justify-content: center; gap: calc(var(--px) * 6); height: calc(var(--px) * 28); margin-top: calc(var(--px) * 6); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .browser-audio-menu-mute-all:hover { border-color: var(--accent); background: var(--surface-selected); }
`
warmHeadStyle("browser-audio-indicator", browserAudioIndicatorStyles)

function pillSummary(sources: readonly LocatedAudibleSource[]): string {
  const hidden = sources.filter(source => source.hiddenDesk)
  const primary = hidden[0] ?? sources[0]!
  if (sources.length === 1) {
    return primary.hiddenDesk ? `${primary.entry.title} · ${primary.deskLabel}` : primary.entry.title
  }
  const hiddenNote = hidden.length > 0 ? ` · ${hidden[0]!.deskLabel}` : ""
  return `${sources.length} playing${hiddenNote}`
}

export const BrowserAudioPill = memo(function BrowserAudioPill({
  sources,
  compact = false,
  onReveal,
  onMuteAll,
}: {
  readonly sources: readonly LocatedAudibleSource[]
  readonly compact?: boolean
  readonly onReveal: (source: LocatedAudibleSource) => void
  readonly onMuteAll: () => void
}) {
  const [open, setOpen] = useState(false)
  const trigger = useRef<HTMLButtonElement>(null)
  const menu = useRef<HTMLDivElement>(null)
  const hasSources = sources.length > 0
  useLayoutEffect(() => {
    const doc = trigger.current?.ownerDocument ?? (typeof document !== "undefined" ? document : null)
    if (doc) ensureHeadStyle(doc, "browser-audio-indicator", browserAudioIndicatorStyles)
  }, [hasSources])
  useChoiceMenu(open ? trigger.current : null, menu, () => setOpen(false))

  if (sources.length === 0) return null
  const hasHiddenDesk = sources.some(source => source.hiddenDesk)
  const summary = pillSummary(sources)
  const portalHost = trigger.current?.closest(".shell") ?? (typeof document !== "undefined" ? document.body : null)

  return (
    <span
      className={`browser-audio-pill${compact ? " compact" : ""}${hasHiddenDesk ? " hidden-desk" : ""}`}
      data-browser-audio-indicator="playing"
      data-hidden-desk={hasHiddenDesk ? "true" : "false"}
      role="group"
      aria-label="Playing browser audio"
    >
      <ToolbarButton
        ref={trigger}
        className="browser-audio-pill-main"
        data-action="browser-audio-menu"
        aria-haspopup="menu"
        aria-expanded={open}
        label={hasHiddenDesk ? `Browser audio playing on hidden desk: ${summary}` : `Browser audio playing: ${summary}`}
        title={hasHiddenDesk ? `Audio playing on hidden desk (${summary})` : `Audio playing (${summary})`}
        onClick={() => setOpen(prev => !prev)}
      >
        <span className="browser-audio-icon" aria-hidden="true"><Icon name="speaker" /></span>
        {compact ? null : <span className="browser-audio-label">{summary}</span>}
      </ToolbarButton>
      {compact ? null : (
        <ToolbarButton
          className="browser-audio-pill-mute"
          data-action="mute-browser-audio"
          label={sources.length === 1 ? `Mute ${sources[0]!.entry.title}` : "Mute all browser audio"}
          title={sources.length === 1 ? "Mute tab" : "Mute all playing tabs"}
          onClick={event => {
            event.stopPropagation()
            setOpen(false)
            onMuteAll()
          }}
        >
          <Icon name="speaker-off" />
        </ToolbarButton>
      )}
      {open && portalHost ? createPortal(
        <div ref={menu} className="provider-menu browser-audio-menu" role="menu" aria-label="Playing browser audio">
          <div className="browser-audio-menu-list">
            {sources.map(source => (
              <div key={source.entry.key} className="browser-audio-menu-row" data-audio-row={source.entry.tabId}>
                <OpenArea
                  role="menuitem"
                  className="browser-audio-menu-show"
                  data-action="browser-audio-show"
                  onClick={() => {
                    setOpen(false)
                    onReveal(source)
                  }}
                >
                  <span className="browser-audio-row-icon" aria-hidden="true"><Icon name="speaker" /></span>
                  <span className="browser-audio-row-copy">
                    <strong>{source.entry.title}</strong>
                    <small>{source.deskLabel}{source.hiddenDesk ? " · Hidden desk" : source.windowMinimized ? " · Minimized" : ""}</small>
                  </span>
                </OpenArea>
                <ToolbarButton
                  role="menuitem"
                  className="browser-audio-menu-mute"
                  data-action="browser-audio-mute-one"
                  label={`Mute ${source.entry.title}`}
                  title="Mute tab"
                  onClick={() => {
                    if (sources.length <= 1) setOpen(false)
                    void source.entry.mute()
                  }}
                >
                  <Icon name="speaker-off" />
                  <span>Mute</span>
                </ToolbarButton>
              </div>
            ))}
          </div>
          {sources.length > 1 || compact ? (
            <ToolbarButton
              role="menuitem"
              className="browser-audio-menu-mute-all"
              data-action="mute-browser-audio"
              label={sources.length > 1 ? "Mute all" : "Mute"}
              onClick={() => {
                setOpen(false)
                onMuteAll()
              }}
            >
              <Icon name="speaker-off" />
              <span>{sources.length > 1 ? "Mute all" : "Mute"}</span>
            </ToolbarButton>
          ) : null}
        </div>,
        portalHost,
      ) : null}
    </span>
  )
})
