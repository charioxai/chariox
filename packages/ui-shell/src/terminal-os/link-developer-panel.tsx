// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext, type ComponentProps } from "react"
import type { LinkCarriers } from "./link-developer-tool.js"
import { openedSurface } from "./lazy-surfaces.js"
import { withPressStyles } from "./press-ready.js"
export { LinkCarriersContext, useLinkCarriers } from "./link-carriers-context.js"

type LinkDeveloperToolProps = ComponentProps<typeof import("./link-developer-panel-view.js")["LinkDeveloperTool"]>
const linkDeveloperTool = openedSurface("link-developer-tool.load", withPressStyles(() => import("./link-developer-panel-view.js")), (module, props: LinkDeveloperToolProps) => <module.LinkDeveloperTool {...props} />, () => null)
export const LinkDeveloperTool = linkDeveloperTool.Surface
export const loadLinkDeveloperTool = linkDeveloperTool.load
