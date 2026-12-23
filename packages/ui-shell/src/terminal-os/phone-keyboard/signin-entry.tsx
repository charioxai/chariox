// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Standalone mount of the in-app phone keyboard for the Chariox sign-in page (/auth/login)
// on phone kiosk. Built as a separate lazy asset (/assets/phone-keyboard/signin.js) so it adds
// 0 bytes to the initial terminal bundle.

import { createRoot } from "react-dom/client"
import PhoneKeyboardHost from "./keyboard-view.js"

const ROOT_ID = "chariox-phone-keyboard-root"

export function mountSignInPhoneKeyboard(doc: Document = document): () => void {
  const existing = doc.getElementById(ROOT_ID)
  if (existing) return () => {}
  const host = doc.createElement("div")
  host.id = ROOT_ID
  host.className = "terminal-os"
  doc.body.append(host)
  const root = createRoot(host)
  root.render(<PhoneKeyboardHost enabled standalone />)
  return () => {
    root.unmount()
    host.remove()
  }
}

if (typeof document !== "undefined" && document.body) {
  mountSignInPhoneKeyboard(document)
}
