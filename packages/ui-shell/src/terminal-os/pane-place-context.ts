// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kept separate from use-pane-place.ts so TerminalOs does not pull use-pane-scroll into the initial bundle.
import { createContext } from "react"
import type { ClientStorage } from "@chariox/terminal-domain"

/** Where panes keep the place their reader left them: the signed-in person's client storage. Absent until the person is known. */
export const PanePlaceContext = createContext<{ readonly storage: ClientStorage; readonly principal: string } | null>(null)
