// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The content of a program window tab. The prototype draws every program that has no
// content yet as one placeholder window; a program only replaces it once the owner has
// approved its design (see PROPOSALS.md).
import { memo, type HTMLAttributes, type ReactNode } from "react"

import type { WindowTab } from "@chariox/terminal-os-model"

import { Icon } from "../icon.js"
import { programs } from "./open-program.js"

/** The content of a program window tab, or null for a tab that is not a program. */
export function renderProgramTab(tab: WindowTab): ReactNode | null {
  if (tab.kind !== "feature" || typeof tab.feature !== "object" || tab.feature === null) return null
  const id = (tab.feature as { id?: unknown }).id
  const program = programs.find(candidate => candidate.id === id)
  if (!program) return null
  return <PlaceholderView icon={program.icon} title={String(tab.title ?? program.title)} />
}

/** The prototype's placeholder window; `line` replaces its "Placeholder" text with a state of the program, and an empty one draws none. */
export const PlaceholderView = memo(function PlaceholderView({ icon, iconNode, title, line = "Placeholder", children, className, ...attributes }: { readonly icon: string; readonly iconNode?: ReactNode; readonly title: string; readonly line?: string } & HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={className ? `feature-view placeholder-view ${className}` : "feature-view placeholder-view"} {...attributes}>
      {iconNode ?? <Icon name={icon} />}
      <h2>{title}</h2>
      {line === "" ? null : <p>{line}</p>}
      {children}
    </div>
  )
})
