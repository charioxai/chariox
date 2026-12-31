// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type RefObject } from "react"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { usePhonePromptHeight } from "./phone-prompt-height.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
export { phonePromptStyles }
import { PhoneFieldDictation, type PhoneFieldDictationProps } from "./phone-field-dictation.js"

warmHeadStyle("phone-prompt", phonePromptStyles)

export type PhonePromptLayoutProps = PhoneFieldDictationProps & { readonly bar: RefObject<HTMLDivElement | null> }

// The phone prompt's placement (above the Dock on the Desk, at the bottom while a window is open) loads with the phone prompt only.
const PhonePromptLayout = memo(function PhonePromptLayout({ bar, ...props }: PhonePromptLayoutProps) {
  useHeadStyle("phone-prompt", phonePromptStyles)
  usePhonePromptHeight(bar)
  return props.navigator ? <PhoneFieldDictation {...props} /> : null
})

export default PhonePromptLayout
