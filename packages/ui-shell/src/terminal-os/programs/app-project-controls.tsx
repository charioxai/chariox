// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { AppButton } from "../../design-system/AppButton.js"
import { ActionControl } from "../action-control.js"

interface Editing {
  readonly pointing: boolean
  readonly onPoint: () => void
  readonly onChanges: () => void
}

// Only the shell supplies these actions. An App's setFooter message never
// acquires a project action, even when its item has the same name.
export type AppProjectState =
  | { readonly phase: "starting" }
  | { readonly phase: "preview"; readonly message: string }
  | { readonly phase: "failed"; readonly onRetry: () => void }
  | (Editing & (
    | { readonly phase: "ready"; readonly message?: string }
    | { readonly phase: "undone"; readonly onRedo: () => void }
    | { readonly phase: "updating" }
    | { readonly phase: "changed"; readonly message?: string; readonly onUndo: () => void }
    | { readonly phase: "update-failed"; readonly onRetry: () => void }
  ))

function projectStatus(project: AppProjectState): string {
  switch (project.phase) {
    case "starting": return "Getting started…"
    case "preview": return project.message
    case "failed": return "Couldn’t finish"
    case "ready": return project.message ?? ""
    case "undone": return "Undone"
    case "updating": return "Updating…"
    case "changed": return project.message ?? "Updated"
    case "update-failed": return "Change failed"
  }
}

export function AppProjectControls({ project }: { readonly project: AppProjectState }) {
  const editing = "onPoint" in project ? project : null
  const message = projectStatus(project)
  return (
    <div className="app-project-controls">
      <ActionControl action="room.app_open"><AppButton
        className={editing?.pointing ? "pressed" : ""}
        aria-pressed={editing?.pointing ?? false}
        disabled={!editing}
        onClick={editing?.onPoint}
      >Point</AppButton></ActionControl>
      <ActionControl action="room.app_open"><AppButton disabled={!editing} onClick={editing?.onChanges}>
        Changes
      </AppButton></ActionControl>
      <span className="app-project-status" role="status" title={message || undefined}>{message}</span>
      {"onRetry" in project ? (
        <ActionControl action="room.app_open"><AppButton onClick={project.onRetry}>Try again</AppButton></ActionControl>
      ) : "onUndo" in project ? (
        <ActionControl action="room.app_open"><AppButton onClick={project.onUndo}>Undo</AppButton></ActionControl>
      ) : "onRedo" in project ? (
        <ActionControl action="room.app_open"><AppButton onClick={project.onRedo}>Redo</AppButton></ActionControl>
      ) : editing?.pointing ? (
        <ActionControl action="room.app_open"><AppButton onClick={editing.onPoint}>Cancel</AppButton></ActionControl>
      ) : null}
    </div>
  )
}
