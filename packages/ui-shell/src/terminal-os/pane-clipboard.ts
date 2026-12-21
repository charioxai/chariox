// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext } from "react"
import type { ClipboardPort } from "@chariox/terminal-domain"
export const PaneClipboardContext = createContext<ClipboardPort | null>(null)
