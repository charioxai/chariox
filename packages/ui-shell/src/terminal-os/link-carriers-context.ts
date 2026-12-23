// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext } from "react"
import type { LinkCarriers } from "./link-developer-tool.js"

/** The page's open kernel links and their carriers; absent in a build without a direct carrier. */
export const LinkCarriersContext = createContext<LinkCarriers | null>(null)
export const useLinkCarriers = () => useContext(LinkCarriersContext)
