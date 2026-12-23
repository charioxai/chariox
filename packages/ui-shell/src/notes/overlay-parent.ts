// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** The topmost open dialog (the capture editor) keeps the overlay above it; otherwise the shell's own element, else the body. */
export function overlayParent(doc: Document, container: HTMLElement | null): HTMLElement {
  const dialogs = doc.getElementsByTagName("dialog")
  for (let index = dialogs.length - 1; index >= 0; index--) {
    const dialog = dialogs[index]!
    if (dialog.hasAttribute("open")) return dialog
  }
  return container ?? doc.body
}
