// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A setting that shows its value and opens its choices. */
export const SettingButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function SettingButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `prompt-setting ${className.trim()}` : "prompt-setting"} {...rest} />
})
