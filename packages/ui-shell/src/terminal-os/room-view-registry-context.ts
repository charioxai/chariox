// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext } from "react"
import type { RoomViewRegistry } from "./room-view-registry.js"

export const RoomViewRegistryContext = createContext<RoomViewRegistry | null>(null)
