// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import type { ParsedCommandApproval } from "@chariox/kernel-client/command-approval"
import { PaneCode } from "./pane-content.js"

/** Structured command approval body shared by Notification center cards and Room interaction popups. */
export const CommandApprovalBody = memo(function CommandApprovalBody({ approval }: { readonly approval: ParsedCommandApproval }) {
  return (
    <div className="center-card-command-approval" data-command-approval="true">
      <div className="center-card-command" data-approval-command>
        <PaneCode text={approval.command} language="sh" limit={Number.POSITIVE_INFINITY} bare />
      </div>
      {approval.folder ? <div className="center-card-approval-meta" data-approval-folder><span className="center-card-approval-label">Folder</span><span className="center-card-approval-value">{approval.folder}</span></div> : null}
      {approval.reason ? <div className="center-card-approval-meta" data-approval-reason><span className="center-card-approval-label">Reason</span><span className="center-card-approval-value">{approval.reason}</span></div> : null}
      {approval.extra ? <span className="center-card-note">{approval.extra}</span> : null}
    </div>
  )
})
