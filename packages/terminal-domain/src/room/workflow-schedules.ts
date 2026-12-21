// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export function workflowSchedulesForSession<T>(session: { readonly workflow_schedules?: readonly T[] | null; readonly workflow_watchdogs?: readonly T[] | null }): readonly T[] {
  return Array.isArray(session.workflow_schedules) ? session.workflow_schedules : Array.isArray(session.workflow_watchdogs) ? session.workflow_watchdogs : []
}
