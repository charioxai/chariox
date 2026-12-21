// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext, type ComponentProps } from "react"
import type { LinkCarriers } from "./link-developer-tool.js"
import { openedSurface } from "./lazy-surfaces.js"

/** The page's open kernel links and their carriers; absent in a build without a direct carrier. */
export const LinkCarriersContext = createContext<LinkCarriers | null>(null)
export const useLinkCarriers = () => useContext(LinkCarriersContext)

type LinkDeveloperToolProps = ComponentProps<typeof import("./link-developer-panel-view.js")["LinkDeveloperTool"]>
const linkDeveloperTool = openedSurface("link-developer-tool.load", () => import("./link-developer-panel-view.js"), (module, props: LinkDeveloperToolProps) => <module.LinkDeveloperTool {...props} />, () => null)
export const LinkDeveloperTool = linkDeveloperTool.Surface
export const loadLinkDeveloperTool = linkDeveloperTool.load
