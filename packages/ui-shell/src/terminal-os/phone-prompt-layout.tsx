// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { PhoneFieldDictation, type PhoneFieldDictationProps } from "./phone-field-dictation.js"

warmHeadStyle("phone-prompt", phonePromptStyles)

// The phone prompt's placement (above the Dock on the Desk, at the bottom while a window is open) loads with the phone prompt only.
export default function PhonePromptLayout(props: PhoneFieldDictationProps) {
  useHeadStyle("phone-prompt", phonePromptStyles)
  return props.navigator ? <PhoneFieldDictation {...props} /> : null
}
