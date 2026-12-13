// Generated from docs/runtime-card-types.json; edit the authoritative list, not this file.
export const runtimeCardTypes: Readonly<Record<string, string>> = Object.freeze({
  "Question": "person action or answer",
  "provider_native_permission": "person action or answer",
  "opencode_permission": "person action or answer",
  "codex_command_approval": "person action or answer",
  "codex_file_change_approval": "person action or answer",
  "claude_permission_hook": "person action or answer",
  "claude_workspace_trust": "person action or answer",
  "provider_account_login": "person action or answer",
  "provider_account_logout": "person action or answer",
  "provider_login_workflow": "person action or answer",
  "provider_auth_recovery": "person action or answer",
  "portable_claude_login": "person action or answer",
  "provider_account_copy": "person action or answer",
  "credential_enrollment": "person action or answer",
  "credential_secret_capture": "person action or answer",
  "credential_secret": "person action or answer",
  "vault_secret_request": "person action or answer",
  "vault_unlock": "person action or answer",
  "vault_passphrase_change": "person action or answer",
  "vault_payment_approval": "person action or answer",
  "sudo_task_approval": "person action or answer",
  "sudo_window_extension": "person action or answer",
  "card_action": "person action or answer",
  "owner_context": "person action or answer",
  "auth_md_claim": "person action or answer",
  "kernel_access_grant": "person action or answer",
  "kernel_enrollment": "person action or answer",
  "machine_acquisition": "person action or answer",
  "app_binding_permission": "person action or answer",
  "workspace_live_sync_permission": "person action or answer",
  "extension_registration_permission": "person action or answer",
  "skill_catalog_permission": "person action or answer",
  "terminal_permission": "person action or answer",
  "watched_process": "person action or answer",
  "app_install": "person action or answer",
  "app_update": "person action or answer",
  "app_publisher_enroll": "person action or answer",
  "app_validation": "person action or answer",
  "app_deployment_consent": "person action or answer",
  "app_clipboard_write": "person action or answer",
  "app_open_link": "person action or answer",
  "app_file_pick": "person action or answer",
  "app_file_export": "person action or answer",
  "app_view_action": "person action or answer",
  "app_view_confirmation": "person action or answer",
  "owner_handoff_click": "live browser card",
  "owner_handoff_input": "live browser card",
  "popup_browser_region": "live browser card",
  "notify_person_notice_origin_agent": "asked-for notification",
  "provider_sign_in_notice_origin_kernel": "person action or answer"
})

export function runtimeCardClass(type: string): string | undefined {
  return Object.hasOwn(runtimeCardTypes, type) ? runtimeCardTypes[type] : undefined
}

export const runtimeCardCopy = Object.freeze({
  "Question": Object.freeze({"dismiss_description":"Close this card everywhere. The agent keeps waiting until you message or resume it."}),
  "app_view_confirmation": Object.freeze({"inspect_full_input":"Inspect full input"}),
  "popup_browser_region": Object.freeze({"show_page":"Show page"}),
  "notify_person_notice_origin_agent": Object.freeze({"machine_copy_failed_title":"Copying to {name} failed","machine_copy_failed_body":"{name} is stopped. Open Machines to retry the copy, start fresh or delete it.","machine_hard_stop_title":"{name} was stopped at its time limit","machine_hard_stop_body":"Chariox stopped {name} at the limit set when it was acquired. Open Machines to start it again.","machine_failed_title":"{name} failed","machine_failed_body":"{name} is not usable. Open Machines to see why, try again or delete it.","usage_alert_agent_rate_title":"{name} passed {threshold}/h","usage_alert_agent_rate_body":"Now at {observed}/h{context}.","usage_alert_account_window_title":"{label} passed {threshold}","usage_alert_account_window_body":"Now at {observed}{window}.","usage_alert_account_spend_title":"{label} passed {threshold}","usage_alert_account_spend_body":"Now at {observed} spent.","usage_alert_default_agent_name":"Agent","usage_alert_context_meter_on_account":" ({meter} on {acct})","usage_alert_context_meter":" ({meter})","usage_alert_context_account":" ({acct})","usage_alert_window_named":" of {meter}","usage_alert_window_unnamed":" of its usage window","device_battery_low_title":"Battery is low","device_battery_low_body":"Plug this machine in before it runs out of power.","device_sim_pin_required_title":"The SIM card needs its PIN","device_sim_pin_required_body":"Calls and mobile data stay off until it is unlocked. Enter the PIN in this machine's mobile settings.","kernel_offline_title":"{name} is offline","kernel_offline_body":"{name} left the relay, so nothing can reach it. This notice goes when it is back.","kernel_relay_link_lost_title":"This kernel lost its relay link","kernel_relay_link_lost_body":"Your other kernels and devices cannot reach this kernel. This notice goes when the link is back.","kernel_degraded_title":"This kernel is degraded","kernel_degraded_body":"One operation has held it longer than its relay token lasts, and nothing would start it again. Restart it to recover."})
})
