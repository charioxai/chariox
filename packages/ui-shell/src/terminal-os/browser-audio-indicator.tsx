// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1264: System bar & phone bar speaker indicator when Room Browser audio is playing, with 1-click mute and jump-to-desk.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useRef, useState } from "react"
import { createPortal } from "react-dom"

import type { LocatedAudibleSource } from "./browser-audio.js"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"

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
      <button
        ref={trigger}
        type="button"
        className="browser-audio-pill-main"
        data-action="browser-audio-menu"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={hasHiddenDesk ? `Browser audio playing on hidden desk: ${summary}` : `Browser audio playing: ${summary}`}
        title={hasHiddenDesk ? `Audio playing on hidden desk (${summary})` : `Audio playing (${summary})`}
        onClick={() => setOpen(prev => !prev)}
      >
        <span className="browser-audio-icon" aria-hidden="true"><Icon name="speaker" /></span>
        {compact ? null : <span className="browser-audio-label">{summary}</span>}
      </button>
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
                <button
                  type="button"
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
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="browser-audio-menu-mute"
                  data-action="browser-audio-mute-one"
                  aria-label={`Mute ${source.entry.title}`}
                  title="Mute tab"
                  onClick={() => {
                    if (sources.length <= 1) setOpen(false)
                    void source.entry.mute()
                  }}
                >
                  <Icon name="speaker-off" />
                  <span>Mute</span>
                </button>
              </div>
            ))}
          </div>
          {sources.length > 1 || compact ? (
            <button
              type="button"
              role="menuitem"
              className="browser-audio-menu-mute-all"
              data-action="mute-browser-audio"
              onClick={() => {
                setOpen(false)
                onMuteAll()
              }}
            >
              <Icon name="speaker-off" />
              <span>{sources.length > 1 ? "Mute all" : "Mute"}</span>
            </button>
          ) : null}
        </div>,
        portalHost,
      ) : null}
    </span>
  )
})
