// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The last row of the machine menu: "Edit name of <machine>". Chosen, the row becomes the Room menu's name field in place (the menu keeps its size):
// Enter saves, Esc cancels only the field, and a refused name leaves the field open so the person can fix it.
import { OpenArea } from "../design-system/OpenArea.js"
import { TextField } from "../design-system/TextField.js"
import { memo, useEffect, useRef, useState } from "react"
import { Icon } from "./icon.js"

export const MachineRenameRow = memo(function MachineRenameRow({ name, save, label = `Edit name of ${name}`, rowClass = "nav-row nav-row-primary" }: { readonly name: string; /** The row's words and its button style, for a menu that names the machine already. */ readonly label?: string; readonly rowClass?: string; /** Resolves false when the kernel did not take the name. */ readonly save: (name: string) => Promise<boolean> }) {
  const [editing, setEditing] = useState(false)
  const [busy, setBusy] = useState(false)
  const row = useRef<HTMLDivElement>(null)
  // UI rule 5: Esc inside the field cancels only the field; the menu stays. The listener is set when the row mounts, which is before the
  // menu's own (a parent's effects run after its children's), so it sees Esc first.
  const editingNow = useRef(editing)
  editingNow.current = editing
  useEffect(() => {
    const doc = row.current?.ownerDocument
    if (!doc) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !editingNow.current || !row.current?.contains(event.target as Node)) return
      event.preventDefault()
      event.stopImmediatePropagation()
      setEditing(false)
    }
    doc.addEventListener("keydown", onKeyDown, true)
    return () => doc.removeEventListener("keydown", onKeyDown, true)
  }, [])
  // The button stays in the row (hidden while editing) so the row keeps its height and width, and the field is laid over it: opening it never resizes the menu.
  return <div ref={row} className="machine-rename-row" data-machine-rename>
    <OpenArea className={rowClass} role="menuitem" data-action="edit-machine-name" tabIndex={editing ? -1 : 0} aria-hidden={editing ? true : undefined} onClick={() => setEditing(true)}><Icon name="edit" /><span>{label}</span></OpenArea>
    {editing ? <form className="room-name-form" onSubmit={event => {
      event.preventDefault()
      const next = (event.currentTarget.elements.namedItem("name") as HTMLInputElement).value.trim()
      if (!next || busy) return
      setBusy(true)
      void save(next).then(saved => { setBusy(false); if (saved) setEditing(false) })
    }}><TextField compact name="name" defaultValue={name} aria-label="Machine name" maxLength={80} autoFocus disabled={busy} /></form> : null}
  </div>
})
