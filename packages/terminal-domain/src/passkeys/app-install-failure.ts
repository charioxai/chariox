// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Shared by the Store and the approval flow. Never display raw codes or an App's migration details. */
export function appInstallFailureReason(code: string | null): string {
  if (code?.startsWith("app_lifecycle_deadline_")) code = "app_lifecycle_deadline"
  if (code?.startsWith("app_update_migration_failed_")) code = "app_update_migration_failed"
  switch (code) {
    case "app_install_node_runtime_unavailable":
      return "This machine has no Node.js 22 or newer that Chariox can use. Run Chariox Setup's repair on this machine (Setup brings its own) or install Node.js 22 or newer, then try again."
    case "app_install_node_configured_unusable":
      return "Chariox is set via CHARIOX_NODE_BIN to use a Node.js that is missing, older than 22, untrusted, or a wrapper script. Point CHARIOX_NODE_BIN to a real Node.js 22 or newer binary or unset it, then restart Chariox."
    case "app_wasm_runtime":
      return "The App runtime on this machine isn't installed correctly. Reinstall Chariox."
    case "app_wasm_containment":
      return "This machine can't isolate the App safely. Install it on another machine."
    case "app_install_node_package_requires_rebuild":
      return "This App was built for an older runtime. Ask the publisher for a newer version."
    case "app_install_package_incompatible_contract_app_older":
      return "This App needs an update before it works with this version of Chariox."
    case "app_install_package_incompatible_contract_app_newer":
      return "This App needs a newer version of Chariox. Update Chariox before installing it."
    case "app_install_package_incompatible_protocol":
    case "app_install_package_incompatible_sdk":
    case "app_install_package_incompatible_contract":
    case "app_install_package_unsupported_feature":
    case "app_aot_incompatible":
      return "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version."
    case "app_install_package_import_not_allowed":
    case "app_install_package_incompatible_resource_policy":
      return "This App needs features this machine doesn't allow. Ask the publisher for a compatible version."
    case "app_install_agents_right_reserved":
      return "Only Apps from Chariox can send messages to your agents. Ask the publisher for a version without this."
    case "app_install_chariox_key_unknown":
      return "This copy of the App doesn't carry Chariox's current signature. Update Chariox, then install the App again from the Store."
    case "app_install_package_invalid_signature":
    case "app_install_package_invalid_developer_key":
      return "Chariox couldn't verify the App's signature. Ask the publisher for a signed copy."
    case "app_install_publisher_not_enrolled":
    case "app_install_package_untrusted_publisher":
      return "This machine doesn't trust the App's publisher. Ask the machine owner to verify the publisher."
    case "app_install_publisher_revoked":
      return "This publisher is no longer trusted. Choose an App from a trusted publisher."
    case "app_register_publisher_conflict":
      return "This update is from a different publisher. Get the update from the original publisher."
    case "app_register_new_version_required":
      return "This version has already been published with different contents. Ask the publisher for a newer version."
    case "app_update_schema_downgrade":
      return "This App version is too old for your saved data. Choose a newer version."
    case "app_update_migration_failed":
      return "The update couldn't convert your saved data. Contact the App publisher before updating."
    case "app_install_upload_digest_mismatch":
    case "app_install_release_archive_mismatch":
    case "app_install_package_integrity_mismatch":
    case "app_aot_integrity":
      return "The App files don't match the published package. Get a new copy from the publisher."
    case "app_install_package_archive_limit":
    case "app_install_release_limit":
    case "app_aot_limit":
      return "This App exceeds the machine's installation limits. Ask the publisher for a smaller package."
    case "app_install_package_invalid_manifest":
    case "app_install_package_invalid_schema":
    case "app_install_package_invalid_arguments":
    case "app_install_package_invalid_archive":
    case "app_install_package_invalid_path":
    case "app_install_package_duplicate_path":
    case "app_install_package_invalid_component":
    case "app_install_package_missing_entry":
    case "app_install_package_unexpected_entry":
    case "app_install_release_unsafe":
    case "app_aot_compile":
      return "The App package is invalid. Ask the publisher for a corrected copy."
    case "app_install_insufficient_storage":
      return "There isn't enough disk space for this App. Free up space on this machine."
    case "app_install_package_io":
    case "app_view_handoff_storage_unavailable":
    case "app_install_storage":
    case "app_lifecycle_storage":
    case "app_aot_store":
      return "Chariox couldn't access the App files. Check disk space and file permissions on this machine."
    case "app_install_upload_aborted":
    case "app_install_upload_incomplete":
    case "app_install_upload_missing_or_expired":
      return "The App upload didn't finish or has expired. Upload the package again."
    case "app_dev_unlock_kernel_vault":
      return "The Vault is locked. Unlock it on this machine to install the App."
    case "app_dev_identity_changed":
      return "The developer identity changed. Check the signing account and rebuild the App."
    case "app_lifecycle_live_limit":
      return "This machine is running as many Apps as it can. Stop an unused App to make room."
    case "app_install_limit":
      return "An installation limit was reached. Finish any pending installs. If none are pending, ask the publisher for a smaller package."
    case "app_install_busy":
    case "app_lifecycle_busy":
    case "app_aot_busy":
    case "app_lifecycle_restart_deferred":
      return "This machine is busy. Wait a moment and try again."
    case "app_lifecycle_deadline":
    case "app_lifecycle_registration_deadline":
      return "The App took too long to start. Try again when the machine is less busy."
    case "app_view_handoff_timeout":
    case "app_view_handoff_conflict":
      return "Chariox couldn't switch to the new version. Save your work and close the App before updating."
    case "app_install_commit_unknown":
      return "Chariox couldn't confirm the installation. Check your installed Apps before installing again."
    case "app_install_session_unavailable":
      return "The Room that requested the installation is unavailable. Start the installation from an active Room."
    case "app_install_approval_required":
      return "This App needs approval. Review the installation request on the machine."
    case "app_install_cancelled":
    case "app_install_stopped":
    case "app_install_approval_expired":
    case "app_install_cancelled_or_expired":
    case "app_lifecycle_registration_cancelled":
    case "app_lifecycle_stopped":
      return "The installation was cancelled or expired. Start a new installation if you still want the App."
    case "app_install_stale":
    case "app_install_authority_changed":
    case "app_lifecycle_authority":
    case "app_install_conflict":
      return "The installation changed while you were reviewing it. Check the current version before installing again."
    case "app_install_invalid":
    case "app_install_invalid_request":
    case "app_install_input_missing":
    case "app_install_not_found":
      return "The installation request is invalid or missing. Start a new installation from the App's page."
    case "app_install_start_rejected":
    case "app_lifecycle_quarantined":
    case "app_lifecycle_health":
    case "app_lifecycle_startup":
    case "app_lifecycle_worker_exit":
    case "app_lifecycle_preparation":
    case "app_lifecycle_registration":
    case "app_lifecycle_notification":
    case "app_lifecycle_notification_not_dispatched":
    case "app_lifecycle_supervisor":
      return "The App couldn't start reliably. Check for an updated version or contact the publisher."
    default:
      return "The App could not be installed."
  }
}
