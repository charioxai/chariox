// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { act } from "react"

/** React chose its text-input event path before this DOM existed, so typing sets the value and calls the field's change handler. */
export async function typeInto(shell: { readonly doc: Document }, selector: string, value: string): Promise<void> {
  const field = shell.doc.querySelector<HTMLInputElement>(selector)!
  await act(async () => {
    Object.getOwnPropertyDescriptor(shell.doc.defaultView!.HTMLInputElement.prototype, "value")!.set!.call(field, value)
    const props = (field as unknown as Record<string, { onChange(event: unknown): void }>)[Object.keys(field).find(key => key.startsWith("__reactProps$"))!]!
    props.onChange({ target: field, currentTarget: field })
  })
}
