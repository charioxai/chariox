// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef } from "react"
import { Icon } from "./icon.js"
import { ActionControl } from "./action-control.js"

const keys = [
  { name: "Esc", label: "Esc", sequence: "\x1b" },
  { name: "Tab", label: "Tab", sequence: "\t" },
  { name: "Left", icon: "arrow-left", sequence: "\x1b[D" },
  { name: "Up", icon: "arrow-up", sequence: "\x1b[A" },
  { name: "Down", icon: "arrow-down", sequence: "\x1b[B" },
  { name: "Right", icon: "arrow-right", sequence: "\x1b[C" },
] as const

export function PhoneTerminalKeys({ ctrl, toggle, pressKey }: { ctrl: boolean; toggle: () => void; pressKey: (text: string) => void }) {
  const keysRow = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const screen = keysRow.current?.parentElement
    const view = screen?.ownerDocument.defaultView
    if (!screen || !view) return
    const viewport = view.visualViewport
    const fit = () => {
      const covered = viewport ? Math.max(0, screen.getBoundingClientRect().bottom - viewport.height - viewport.offsetTop) : 0
      screen.style.setProperty("--terminal-keyboard", covered + "px")
    }
    fit()
    viewport?.addEventListener("resize", fit)
    viewport?.addEventListener("scroll", fit)
    return () => { viewport?.removeEventListener("resize", fit); viewport?.removeEventListener("scroll", fit); screen.style.removeProperty("--terminal-keyboard") }
  }, [])
  return <div ref={keysRow} role="toolbar" aria-label="Terminal keys" className="phone-terminal-keys" onPointerDown={event => event.preventDefault()}>
    <ActionControl action="room.terminal"><button type="button" data-terminal-key="Ctrl" aria-pressed={ctrl} onClick={toggle}>Ctrl</button></ActionControl>
    {keys.map(key => <ActionControl key={key.name} action="room.terminal"><button type="button" data-terminal-key={key.name} aria-label={key.name} onClick={() => pressKey(key.sequence)}>{"icon" in key ? <Icon name={key.icon} /> : key.label}</button></ActionControl>)}
  </div>
}
