//! Explain the exact rights that would have required an approval.
use super::{friendly_app_name, known_generator_name};
use chariox_app_runtime::installation::activation::{
    approval_requirement, ApprovalRequirement, AuthoritySet,
};
use serde_json::Value;

pub(super) fn personal_update_notice(review: &Value, previous: &Value) -> String {
    let mut notice = format!("Updated {}.", friendly_app_name(review));
    if previous["keyId"].is_string() && previous["keyId"] != review["keyId"] {
        notice.push_str(" Your Apps and their data are still here, and you can release updates again on this computer.");
    }
    let Ok(current) = serde_json::from_value::<AuthoritySet>(review["authoritySet"].clone()) else {
        notice.push_str(
            " Open App settings to check access because the permission list is unavailable.",
        );
        return notice;
    };
    let approved = serde_json::from_value::<AuthoritySet>(previous["authoritySet"].clone()).ok();
    if let ApprovalRequirement::Prompt { added } = approval_requirement(approved.as_ref(), &current)
    {
        if !added.is_empty() {
            notice.push_str(if approved.is_some() {
                "\nNew access"
            } else {
                "\nCurrent access"
            });
            for atom in added {
                notice.push_str("\n• ");
                // A new kind of authority must stay visible until it has a label.
                notice.push_str(&describe(&atom).unwrap_or(atom));
            }
        }
    }
    notice
}

pub(super) fn provider_name(provider: &str) -> &str {
    match provider {
        "microsoft" => "Microsoft",
        "google" => "Google",
        other => other,
    }
}

pub(super) fn voice_access(mode: &str) -> &'static str {
    match mode {
        "listen" => "Listen to your voice",
        "speak" => "Speak aloud",
        "duplex" => "Talk and listen at the same time",
        _ => "Use voice",
    }
}

fn request_action(method: &str) -> &'static str {
    match method {
        "GET" | "HEAD" => "Read data from",
        "POST" => "Send data to",
        "PUT" | "PATCH" => "Change data at",
        "DELETE" => "Delete data at",
        "OPTIONS" => "Check available actions at",
        _ => "Connect to",
    }
}

fn describe(atom: &str) -> Option<String> {
    let (kind, detail) = atom.split_once(':').unwrap_or((atom, ""));
    Some(match (kind, detail) {
        ("agent-actions", _) => {
            let (group, label) = detail.rsplit_once(':')?;
            let right = match label {
                "private" => "work with private data",
                "spends" => "spend money",
                "reaches_people" => "contact people",
                "permanent" => "make permanent changes",
                "security" => "change security settings",
                _ => return None,
            };
            format!("Actions in {group} can {right}")
        }
        ("route" | "critical-route" | "verified-route", _) => {
            let (origin, rest) = detail.split_once(' ')?;
            let (method, rest) = rest.split_once(' ')?;
            let (path, connection) = rest.rsplit_once(' ')?;
            let check = match kind {
                "critical-route" => " with a critical action check",
                "verified-route" => " with user verification",
                _ => "",
            };
            format!(
                "{} {origin}{path} ({method}) through {connection}{check}",
                request_action(method)
            )
        }
        ("network", _) => {
            let (origin, method) = detail.rsplit_once(' ')?;
            format!("{} {origin} ({method})", request_action(method))
        }
        ("credential-route" | "credential-route-graphql", _) => {
            let (origin, rest) = detail.split_once(' ')?;
            let (account, rest) = rest.split_once(' ')?;
            let (method, rest) = rest.split_once(' ')?;
            let (path, safety) = rest.rsplit_once(' ')?;
            format!(
                "{} {origin}{path} with account {account} ({method}, {safety} access)",
                request_action(method)
            )
        }
        ("sign-in-right" | "sign-in-server", _) => {
            let (id, rest) = detail.split_once(' ')?;
            let (provider, rest) = rest.split_once(' ')?;
            let (account, value) = rest.split_once(' ')?;
            let provider = provider_name(provider);
            if kind == "sign-in-right" {
                format!("Sign in with {provider} as {account} ({id}) with permission {value}")
            } else {
                let server = value.replace(" starttls", " using STARTTLS");
                format!("Use {provider} account {account} ({id}) on {server}")
            }
        }
        ("harnesses-scope", "app_data") => "Run agents in this App’s data folder".into(),
        ("harnesses-scope", "approved_folders") => "Run agents in folders you approve".into(),
        ("harnesses-provider", _) => format!("Run agents through {detail}"),
        ("schedules-limit", _) => format!("Set up to {detail} timers"),
        ("schedules", _) => format!("Run {detail} on a schedule"),
        ("event-routing-routes", _) => {
            let (source, limit) = detail.rsplit_once(' ')?;
            format!(
                "Set up to {limit} incoming event routes from {}",
                known_generator_name(source)
            )
        }
        ("event-routing" | "connection", _) => {
            let (source, action) = detail.split_once(':')?;
            let source = known_generator_name(source);
            if kind == "connection" {
                format!("Use {action} through {source}")
            } else {
                format!("Receive {action} events from {source}")
            }
        }
        ("workspace", _) => format!("Commit and push code with GitHub account {detail}"),
        ("tcp-port", _) => format!("Connect on port {detail}"),
        ("tcp-dynamic-hosts", _) => "Connect to servers you choose or the App discovers".into(),
        ("tcp-dns-srv", _) => format!("Look up servers for {detail}"),
        ("tcp-require-tls", _) => "Require encrypted connections".into(),
        ("tcp-start-tls", _) => "Start encryption after the server greeting (STARTTLS)".into(),
        ("clipboard", "read") => "Read your clipboard".into(),
        ("clipboard", "write") => "Write to your clipboard".into(),
        ("files", "user_selected") => "Open files you choose".into(),
        ("files", "user_folder") => "Open a folder you choose".into(),
        ("voice", _) => voice_access(detail).into(),
        ("contacts", "read") => "Read your contacts".into(),
        ("agents" | "workflows", _) => {
            let verb = match detail {
                "select" => "Choose",
                "read" => "Read",
                "create" => "Create",
                "update" => "Change",
                "activate" => "Start",
                _ => return None,
            };
            format!("{verb} {kind}")
        }
        _ => return None,
    })
}
