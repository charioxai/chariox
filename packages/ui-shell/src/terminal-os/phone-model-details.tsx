// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What follows the model's name on the phone's model button: beside it where the row has room, else on a second line.
import { Icon } from "./icon.js"

/** Typing hides the access alone (row 1070); the variant and the fast mode always show. */
export function PhoneModelDetails({ access, variant, fast }: { readonly access: string | null; readonly variant: string | null; readonly fast: boolean }) {
  if (!access && !variant && !fast) return null
  return <span className="phone-model-details">
    {access || variant ? <span className="phone-model-effort">
      {access ? <small className="phone-model-summary">{variant ? `${access} / ` : access}</small> : null}
      {variant ? <small className="phone-model-variant">{variant}</small> : null}
    </span> : null}
    {fast ? <Icon name="bolt" className="prompt-speed-bolt" /> : null}
  </span>
}
