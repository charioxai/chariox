// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { settingsAccountsStyles } from "./settings-accounts-styles.js"

test("row 2702: phone Settings Accounts controls meet 44px touch targets without :has()", () => {
  const phone = /@media \(max-width: 700px\) \{([\s\S]*?)\n\}/.exec(settingsAccountsStyles)?.[1]
  assert.ok(phone, "settingsAccountsStyles defines a @media (max-width: 700px) block")
  assert.match(phone, /\.settings-account-add/, "phone block covers .settings-account-add")
  assert.match(phone, /\.settings-account-signin/, "phone block covers .settings-account-signin")
  assert.match(phone, /\[data-action="refresh-copy-logins"\]/, "phone block covers refresh-copy-logins")
  assert.match(phone, /\.settings-account-login-links/, "phone block covers .settings-account-login-links")
  assert.match(phone, /\.settings-account-input/, "phone block covers .settings-account-input")
  assert.match(phone, /\.account-alert-input/, "phone block covers .account-alert-input")
  assert.match(phone, /\.account-alert-btn/, "phone block covers .account-alert-btn")
  assert.match(phone, /\.settings-account-app-choice\s+label/, "phone block covers .settings-account-app-choice label")
  assert.doesNotMatch(phone, /:has\(/, "phone block uses no :has() selectors")
})
