// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Import first in a test that types into a React-controlled field: React decides at load time whether the
// page has `input` events, so a DOM must already be the global then.
import { JSDOM } from "jsdom"

const dom = new JSDOM("<!doctype html><body></body>")
Object.assign(globalThis, { window: dom.window, document: dom.window.document })
