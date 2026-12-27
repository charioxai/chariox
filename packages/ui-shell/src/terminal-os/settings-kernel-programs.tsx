// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine's Extensions, Skills and Slices as Settings sections: the same views their windows had, for the machine
// selected in the top-bar machine chip, the one machine every Settings section shows.
import { memo } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { ShellState } from "@chariox/terminal-os-model"

import { ExtensionsWindow } from "./programs/extensions-window.js"
import { SkillsWindow } from "./programs/skills-window.js"
import { SlicesWindowChunk } from "./lazy-surfaces.js"
import type { RoomApp } from "./room-apps.js"
import { cachedViewMarks } from "../platform/os-view-cache-window.js"

/** What the machine's sections read: the shell for the Room they act in, and whether Settings is the window in front. */
export type SettingsPrograms = {
  readonly navigator: Navigator
  readonly shell: ShellState
  readonly current: boolean
  readonly openApp: (kernelId: KernelId, app: RoomApp) => void
}

export const KernelProgramSection = memo(function KernelProgramSection({ program, title, programs, kernelId }: {
  readonly program: "extensions" | "skills" | "slices"
  readonly title: string
  readonly programs: SettingsPrograms
  /** The selected machine (top-bar chip); null while there is none. */
  readonly kernelId: KernelId | null
}) {
  return <div className={`settings-window settings-kernel-program settings-${program}`} data-settings-program={program} data-selected-machine={kernelId ?? ""} {...(kernelId === null ? cachedViewMarks("settings", true) : {})}>
    {kernelId === null || program !== "slices" ? <h3 className="settings-window-section">{title}</h3> : null}
    {kernelId === null ? <p className="settings-accounts-note">Add a machine in Settings &gt; Machines to see its {title.toLowerCase()}.</p>
      : program === "extensions" ? <ExtensionsWindow key={kernelId} navigator={programs.navigator} shell={programs.shell} kernelId={kernelId} title={title} current={programs.current} cachedKind="settings" open={app => programs.openApp(kernelId, app)} />
      : program === "skills" ? <SkillsWindow key={kernelId} navigator={programs.navigator} shell={programs.shell} kernelId={kernelId} title={title} current={programs.current} cachedKind="settings" />
      : <SlicesWindowChunk key={kernelId} navigator={programs.navigator} kernelId={kernelId} title={title} current={programs.current} cachedKind="settings" />}
  </div>
})
