//! The registered kernel-access grant and extension card (`kernel_access_grant`).
//! Keeps all owner-facing access-card copy inside the card registry while enforcing
//! the requester harness-verification boundary: never admits executable path text
//! into prose copy, and strips control / Unicode bidi characters from display labels.
use super::{InteractionRequest, InteractionSurface};
use crate::local::KernelAccessRequester;
use crate::runtime::kernel_access::requester::harness_name;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};

/// Verified Chariox-managed agent identity for a managed-agent access card.
pub(in crate::runtime::state) struct KernelAccessAgentOrigin<'a> {
    pub agent_id: &'a str,
    pub agent_name: &'a str,
    pub room_name: &'a str,
}

/// Strips control and Unicode bidi characters from a display label (machine, agent, Room).
pub(crate) fn sanitize_display_label(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Owner-facing requester label for an external process: names only a harness
/// verified by exact configured path, plus its OS-verified PID.
pub(crate) fn external_asker_label(harness: Option<&str>, pid: u32) -> String {
    let who = harness_name(harness).unwrap_or("External process");
    format!("{who} (PID {pid})")
}

/// Machine- and origin-qualified owner copy for external access requests and extensions.
/// Names only a harness this kernel recognises by exact configured path (never text from
/// the executable path), alongside the target machine name and OS-verified requesting PID.
pub(crate) fn access_popup_copy(
    harness: Option<&str>,
    pid: u32,
    machine: Option<&str>,
    reason: Option<&str>,
    grant: bool,
    durable: bool,
    remaining_minutes: u64,
) -> (String, String) {
    let machine = machine.and_then(sanitize_display_label);
    let who = harness_name(harness).unwrap_or("External process");
    let origin = match machine.as_deref() {
        Some(machine) => format!("{who} (PID {pid}) on {machine}"),
        None => format!("{who} (PID {pid})"),
    };
    if grant {
        let title = match machine.as_deref() {
            Some(machine) => format!("Access to {machine}"),
            None => crate::session::runtime_card_copy("kernel_access_grant", "title")
                .expect("kernel_access_grant title copy must be registered")
                .to_owned(),
        };
        if durable {
            let scope_key = if harness.is_some() {
                "durable_scope_harness"
            } else {
                "durable_scope_executable"
            };
            let scope = crate::session::runtime_card_copy("kernel_access_grant", scope_key)
                .expect("kernel_access_grant durable scope copy must be registered");
            let body = crate::session::runtime_card_copy("kernel_access_grant", "durable_body")
                .expect("kernel_access_grant durable body copy must be registered");
            return (
                title,
                body.replace("{who}", &origin).replace("{scope}", scope),
            );
        }
        let reason_part = reason
            .and_then(sanitize_display_label)
            .map(|purpose| format!(" Reason: “{purpose}”."))
            .unwrap_or_default();
        return (
            title,
            format!("{origin} wants access to all your machines.{reason_part} Allow?"),
        );
    }
    let title = match machine.as_deref() {
        Some(machine) => format!("Extend access to {machine}"),
        None => "Extend external agent access".to_owned(),
    };
    let minutes = remaining_minutes.max(1);
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    (
        title,
        format!("{origin}: access to all your machines ends in {minutes} {unit}. Extend?"),
    )
}

/// Machine- and origin-qualified owner copy for a Chariox-managed agent's access request or extension.
pub(crate) fn managed_agent_access_copy(
    agent_name: &str,
    room_name: &str,
    pid: u32,
    machine: Option<&str>,
    purpose: Option<&str>,
    grant: bool,
    remaining_minutes: u64,
) -> (String, String) {
    let machine = machine.and_then(sanitize_display_label);
    let agent = sanitize_display_label(agent_name).unwrap_or_else(|| "Agent".to_owned());
    let room = sanitize_display_label(room_name).unwrap_or_else(|| "Room".to_owned());
    let origin = match machine.as_deref() {
        Some(machine) => format!("{agent} in {room} on {machine}"),
        None => format!("{agent} in {room}"),
    };
    if grant {
        let title = match machine.as_deref() {
            Some(machine) => format!("Agent access to {machine}"),
            None => "Agent access".to_owned(),
        };
        let purpose = purpose
            .and_then(sanitize_display_label)
            .unwrap_or_else(|| "Run commands on another of your machines".to_owned());
        return (
            title,
            format!("{origin} asks for access to all your machines. Reason: “{purpose}”."),
        );
    }
    let title = match machine.as_deref() {
        Some(machine) => format!("Extend agent access to {machine}"),
        None => "Extend agent access".to_owned(),
    };
    let minutes = remaining_minutes.max(1);
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    (
        title,
        format!(
            "{origin} (PID {pid}): access to all your machines ends in {minutes} {unit}. Extend?"
        ),
    )
}

impl InteractionRequest {
    pub(in crate::runtime::state) fn kernel_access_grant(
        (grant_id, action): (&str, &str),
        requester: KernelAccessRequester,
        machine: Option<&str>,
        agent: Option<KernelAccessAgentOrigin<'_>>,
        reason: Option<&str>,
        durable: bool,
        (remaining_minutes, timeout_sec): (u64, u64),
    ) -> Self {
        let grant = action == "grant";
        let managed = agent.is_some();
        let (title, message, asker_name, related_agent_id) = match agent {
            Some(origin) => {
                let (title, message) = managed_agent_access_copy(
                    origin.agent_name,
                    origin.room_name,
                    requester.pid,
                    machine,
                    reason,
                    grant,
                    remaining_minutes,
                );
                let agent_label =
                    sanitize_display_label(origin.agent_name).unwrap_or_else(|| "Agent".to_owned());
                let room_label =
                    sanitize_display_label(origin.room_name).unwrap_or_else(|| "Room".to_owned());
                (
                    title,
                    message,
                    format!("{agent_label} in {room_label}"),
                    Some(origin.agent_id.to_owned()),
                )
            }
            None => {
                let (title, message) = access_popup_copy(
                    requester.provider_harness.as_deref(),
                    requester.pid,
                    machine,
                    reason,
                    grant,
                    durable,
                    remaining_minutes,
                );
                let asker =
                    external_asker_label(requester.provider_harness.as_deref(), requester.pid);
                (title, message, asker, None)
            }
        };
        let mut interaction = RuntimeInteraction::for_kernel_operation(
            format!("{grant_id}-{action}"),
            format!("access-{action}:{grant_id}"),
            title,
            message,
            vec![
                RuntimeInteractionChoice::new(
                    "refuse",
                    if managed { "Deny" } else { "Refuse" },
                    "refuse",
                    None,
                ),
                RuntimeInteractionChoice::new(
                    "approve",
                    "Approve",
                    "approve",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                )
                .requiring_passkey(),
            ],
        )
        .with_timeout_sec(timeout_sec)
        .with_requester(requester);
        if let Some(agent_id) = related_agent_id {
            interaction = interaction.with_related_agent_id(agent_id);
        }
        interaction.set_asker_name(Some(asker_name));
        Self(
            InteractionSurface::named("kernel_access_grant"),
            interaction,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_1092_access_copy_names_target_machine_and_origin_for_external_managed_and_extensions() {
        let (title, msg) = access_popup_copy(Some("codex"), 77, Some("b3"), None, true, false, 30);
        assert_eq!(title, "Access to b3");
        assert_eq!(
            msg,
            "Codex (PID 77) on b3 wants access to all your machines. Allow?"
        );
        assert_eq!(external_asker_label(Some("codex"), 77), "Codex (PID 77)");
        assert_eq!(external_asker_label(None, 88), "External process (PID 88)");

        let (ext_title, ext_msg) =
            access_popup_copy(None, 88, Some("phone"), None, false, false, 5);
        assert_eq!(ext_title, "Extend access to phone");
        assert_eq!(
            ext_msg,
            "External process (PID 88) on phone: access to all your machines ends in 5 minutes. Extend?"
        );

        let (agent_title, agent_msg) = managed_agent_access_copy(
            "builder",
            "Deploy",
            99,
            Some("b3"),
            Some("check phone status"),
            true,
            30,
        );
        assert_eq!(agent_title, "Agent access to b3");
        assert_eq!(
            agent_msg,
            "builder in Deploy on b3 asks for access to all your machines. Reason: “check phone status”."
        );

        let (agent_ext_title, agent_ext_msg) =
            managed_agent_access_copy("builder", "Deploy", 99, Some("b3"), None, false, 1);
        assert_eq!(agent_ext_title, "Extend agent access to b3");
        assert_eq!(
            agent_ext_msg,
            "builder in Deploy on b3 (PID 99): access to all your machines ends in 1 minute. Extend?"
        );
    }

    #[test]
    fn row_1092_registry_card_builds_external_and_managed_access_interactions() {
        let req = KernelAccessRequester {
            executable: "/usr/bin/bash".into(),
            pid: 42,
            process_start_id: "123".into(),
            process_exec_version: 0,
            provider_harness: None,
        };
        let InteractionRequest(_, external) = InteractionRequest::kernel_access_grant(
            ("access-1", "grant"),
            req.clone(),
            Some("phone"),
            None,
            Some("deploy hotfix"),
            false,
            (0, 300),
        );
        assert_eq!(external.title(), Some("Access to phone"));
        assert_eq!(external.asker_name(), Some("External process (PID 42)"));
        assert_eq!(external.related_agent_id(), None);
        assert!(external.message().contains("Reason: “deploy hotfix”"));

        let InteractionRequest(_, managed) = InteractionRequest::kernel_access_grant(
            ("access-2", "extension"),
            req,
            Some("b3"),
            Some(KernelAccessAgentOrigin {
                agent_id: "agent-1",
                agent_name: "builder",
                room_name: "Deploy",
            }),
            None,
            false,
            (5, 300),
        );
        assert_eq!(managed.title(), Some("Extend agent access to b3"));
        assert_eq!(managed.asker_name(), Some("builder in Deploy"));
        assert_eq!(managed.related_agent_id(), Some("agent-1"));
        assert!(managed.message().contains(
            "builder in Deploy on b3 (PID 42): access to all your machines ends in 5 minutes."
        ));
    }
}
