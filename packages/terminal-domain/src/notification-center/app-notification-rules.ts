// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The per-App notification rules as the Notification center's settings change them (loaded with the window). The rules themselves are
// part of the Inbox (`person-inbox.ts`), which the shell reads from its first frame.
import { BUILTIN_MESSAGES_APP_ID, BUILTIN_PHONE_APP_ID, type AppNotificationRule } from "./person-inbox.js"

/** The rule an App has until the person picks one: Phone and Messages ring, every other App waits in the center. */
export function defaultAppNotificationRule(appId: string): AppNotificationRule {
  return appId === BUILTIN_PHONE_APP_ID || appId === BUILTIN_MESSAGES_APP_ID ? "banner_and_sound" : "center_only"
}

export function setAppNotificationRuleRequest(appId: string, rule: AppNotificationRule) {
  return { SetAppNotificationRule: { app_id: appId, rule } }
}
