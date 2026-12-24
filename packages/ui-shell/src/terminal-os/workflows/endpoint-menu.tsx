// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { MenuChoice } from "../../design-system/MenuChoice.js"
import { ActionControl } from "../action-control.js"
import { memo } from "react"
import { DetailsMenu } from "../details-menu.js"
import { Icon } from "../icon.js"

/** The approved entry-point inspector's existing field menu. */
export const EndpointMenu = memo(function EndpointMenu({ label, value, options, choose }: { readonly label: string; readonly value: string; readonly options: readonly (readonly [string, string])[]; readonly choose: (value: string) => void }) {
  return <div className="workflow-endpoint-field"><span>{label}</span><DetailsMenu className="workflow-node-schema-picker" data-endpoint-menu={label}>
    <summary className="workflow-settings-button"><span>{options.find(([id]) => id === value)?.[1] || "None"}</span><Icon name="chevron" /></summary>
    <div className="agent-option-choices">{options.map(([id, text]) => <ActionControl key={id} action="workflow.endpoint"><MenuChoice aria-pressed={id === value} onClick={event => { choose(id); event.currentTarget.closest("details")!.open = false }}><span>{text}</span></MenuChoice></ActionControl>)}</div>
  </DetailsMenu></div>
})
