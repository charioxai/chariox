// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Renders trusted, already-sanitized markup into a div. React 19 writes `innerHTML`
// again whenever the `dangerouslySetInnerHTML` object is new, even when the markup is
// equal, which replaces the nodes under a text selection, a scroll anchor or a region
// capture on every refresh. The object is kept while the markup stays the same.
import { memo, useMemo, type HTMLAttributes } from "react"

export const Markup = memo(function Markup({ html, ...props }: { readonly html: string } & Omit<HTMLAttributes<HTMLDivElement>, "dangerouslySetInnerHTML" | "children">) {
  const markup = useMemo(() => ({ __html: html }), [html])
  return <div {...props} dangerouslySetInnerHTML={markup} />
})
