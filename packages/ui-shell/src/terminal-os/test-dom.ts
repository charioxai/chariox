// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Import first in a test that types into a React-controlled field: React decides at load time whether the
// page has `input` events, so a DOM must already be the global then.
import { JSDOM } from "jsdom"

const dom = new JSDOM("<!doctype html><body></body>")
// JSDOM does not reflect HTMLElement.inert to the [inert] attribute; match browser CSS matching.
if (!("inert" in dom.window.HTMLElement.prototype)) {
  Object.defineProperty(dom.window.HTMLElement.prototype, "inert", {
    get() { return this.hasAttribute("inert") },
    set(value: boolean) { if (value) this.setAttribute("inert", ""); else this.removeAttribute("inert") },
  })
}
Object.assign(globalThis, { window: dom.window, document: dom.window.document })
