// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { PhoneFieldDictation, type PhoneFieldDictationProps } from "./phone-field-dictation.js"

// The phone prompt's placement (above the Dock on the Desk, at the bottom while a window is open) loads with the phone prompt only.
export default function PhonePromptLayout(props: PhoneFieldDictationProps) {
  return (
    <>
      <style>{phonePromptStyles}</style>
      {props.navigator ? <PhoneFieldDictation {...props} /> : null}
    </>
  )
}
