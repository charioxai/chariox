// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Every module that draws a `kernel-browser-…` element imports this, so the Browser's rules are there with the code that needs them.
import { browserStyles } from "../styles/screenshot.js"
import { installBrowserStyles } from "../terminal-os/shell-sheets.js"

installBrowserStyles(browserStyles)
