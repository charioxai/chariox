// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keeps a disambiguating machine suffix like " (53AB)" intact when space is tight,
// putting the ellipsis on the machine base name instead of cutting off the identifier.
import type { HTMLAttributes } from "react"

const DISAMBIGUATOR = /^(.+?)( \([A-Z0-9]{4,}\))$/

export function splitMachineName(name: string): { readonly base: string; readonly suffix: string | null } {
  const match = DISAMBIGUATOR.exec(name)
  return match ? { base: match[1]!, suffix: match[2]! } : { base: name, suffix: null }
}

export function MachineName({ name, className, ...rest }: { readonly name: string; readonly className?: string } & Omit<HTMLAttributes<HTMLSpanElement>, "children">) {
  const { base, suffix } = splitMachineName(name)
  if (!suffix) return <span className={className} {...rest}>{name}</span>
  return (
    <span className={className ? `${className} machine-name-split` : "machine-name-split"} {...rest}>
      <span className="machine-name-base">{base}</span>
      <span className="machine-name-suffix">{suffix}</span>
    </span>
  )
}
