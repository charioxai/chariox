// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
import { notificationStyles } from "./notification-styles.js"

test("row 2705: phone notification menus and Notification Center controls meet 44px touch targets without :has()", () => {
  const notifPhone = /@media \(max-width: 700px\) \{([\s\S]*?)\n\}/.exec(notificationStyles)?.[1]
  assert.ok(notifPhone, "notificationStyles defines a @media (max-width: 700px) block")
  assert.match(notifPhone, /\.notification-source-search/, "covers .notification-source-search")
  assert.match(notifPhone, /\.notification-source-row/, "covers .notification-source-row")
  assert.match(notifPhone, /\.notification-list-row\s+\.nav-row-trailing-action/, "covers .notification-list-row remove button")
  assert.match(notifPhone, /\.notification-exit-switch/, "covers .notification-exit-switch controls")
  assert.doesNotMatch(notifPhone, /:has\(/, "notificationStyles phone block uses no :has()")

  const centerPhone = /@media \(max-width: 700px\) \{([\s\S]*?)\n\}/.exec(notificationCenterStyles)?.[1]
  assert.ok(centerPhone, "notificationCenterStyles defines a @media (max-width: 700px) block")
  assert.match(centerPhone, /\.center-row-open/, "covers .center-row-open")
  assert.match(centerPhone, /\[data-inventory-table\]\s+\.window-action/, "covers inventory table row menu buttons")
  assert.match(centerPhone, /\.center-card-meta\s+\.window-action/, "covers card header menu buttons")
  assert.match(centerPhone, /\.center-section-actions/, "covers .center-section-actions")
  assert.match(centerPhone, /\.center-card\s+\.work-icon-action\.work-choice/, "covers Notice and Interaction card choice actions")
  assert.match(centerPhone, /\.center-card-reply\s+input/, "covers Notification Center inline reply input")
  assert.match(centerPhone, /\.center-inspector/, "covers .center-inspector actions")
  assert.doesNotMatch(centerPhone, /:has\(/, "notificationCenterStyles phone block uses no :has()")
})
