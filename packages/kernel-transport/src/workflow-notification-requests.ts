// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export { registerWorkflowNotificationSourceRequest, attachWorkflowNotificationRequest, listWorkflowNotificationsRequest, detachWorkflowNotificationRequest } from "@chariox/kernel-client/notifications"
export type * from "@chariox/kernel-client/notifications"

export const workflowNotificationsMinimumProtocolVersion = 998
// notifications are part of the landed protocol from 998 onward.
export function kernelSupportsWorkflowNotifications(version: number | null | undefined): boolean {
  return typeof version === "number" && Number.isInteger(version) && version >= workflowNotificationsMinimumProtocolVersion
}
