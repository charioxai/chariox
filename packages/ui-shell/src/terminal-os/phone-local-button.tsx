// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Phone-only local chrome buttons (menu openers, carousel scroll, page-back, non-actionable sheet triggers) that have no shell
// catalogue action and must not carry a mislabeled `data-ui-action` attribute. Restricted to allowlisted phone chrome files by
// `action-control` lint in `scripts/lint-terminal-boundaries.mjs`.
import type { ComponentPropsWithRef } from "react"

export function PhoneLocalButton(props: ComponentPropsWithRef<"button"> & { readonly "data-phone-local": string }) {
  return <button {...props} />
}
