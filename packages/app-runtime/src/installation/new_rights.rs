// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The rights an update adds, as the lines its owner reads. Every client and every agent shows these
//! words as they are, so all of them ask the same question.
use super::activation::{
    NETWORK_ANY_PATH, TCP_WITHOUT_TLS, UNCONFIRMED_ROUTE, WEAKER_CONFIRMED_ROUTE,
};

fn host(origin: &str) -> &str {
    origin.split_once("://").map_or(origin, |(_, host)| host)
}

fn generator(id: &str) -> &str {
    // Only Chariox's own generators get a short name, so none can pass as a known service.
    match id {
        "dev.chariox.github" => "GitHub",
        "dev.chariox.gitlab" => "GitLab",
        "dev.chariox.linear" => "Linear",
        "dev.chariox.slack" => "Slack",
        other => other,
    }
}

fn asset(verb: &str) -> &str {
    match verb {
        "select" => "Choose",
        "read" => "Read",
        "create" => "Create",
        "update" => "Change",
        "activate" => "Turn on",
        other => other,
    }
}

/// One plain line per new right, each once, in the order of `added` (the atoms of
/// [`super::activation::ApprovalRequirement::Prompt`]).
pub fn lines(added: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for atom in added {
        let line = line(atom);
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines
}

fn line(atom: &str) -> String {
    if atom == TCP_WITHOUT_TLS {
        return "Connects to servers without encryption".into();
    }
    if let Some(origin) = atom.strip_prefix(NETWORK_ANY_PATH) {
        return format!("Reaches every address on {}", host(origin));
    }
    if let Some(route) = atom.strip_prefix(WEAKER_CONFIRMED_ROUTE) {
        let origin = route.split(' ').next().unwrap_or_default();
        return format!(
            "Changes data on {} after you confirm it, without checking that it is you",
            host(origin)
        );
    }
    if let Some(route) = atom.strip_prefix(UNCONFIRMED_ROUTE) {
        let origin = route.split(' ').next().unwrap_or_default();
        return format!("Changes data on {} without asking you first", host(origin));
    }
    match atom {
        "tcp-dynamic-hosts" => return "Connects to any server".into(),
        "tcp-start-tls" => {
            return "Connects to servers that turn encryption on only after connecting".into()
        }
        "device-camera" => return "Use this machine's camera".into(),
        "device-sound" => return "Play audio on this machine".into(),
        "contacts:read" => return "Read your contacts".into(),
        "clipboard:read" => return "Read your clipboard".into(),
        "clipboard:write" => return "Write to your clipboard".into(),
        "files:user_selected" => return "Open files you choose".into(),
        "files:user_folder" => return "Open a folder you choose".into(),
        "voice:listen" => return "Turns speech into text".into(),
        "voice:speak" => return "Speaks aloud".into(),
        "voice:duplex" => return "Holds spoken conversations".into(),
        "harnesses-scope:app_data" => return "Its own agents work with its data".into(),
        "harnesses-scope:approved_folders" => {
            return "Its own agents work in the folders you choose".into()
        }
        _ => {}
    }
    let Some((kind, rest)) = atom.split_once(':') else {
        return format!("New right: {atom}");
    };
    let words: Vec<&str> = rest.split(' ').collect();
    match (kind, words.as_slice()) {
        ("network", [origin, "GET" | "HEAD" | "OPTIONS"]) => {
            format!("Reads data from {}", host(origin))
        }
        ("network", [origin, _]) => format!("Changes data on {}", host(origin)),
        ("credential-route" | "credential-route-graphql", [origin, account, .., safety]) => {
            let host = host(origin);
            match *safety {
                "read" => format!("Reads data from {host} with your {account} account"),
                "write" => format!("Changes data on {host} with your {account} account"),
                _ => format!("Deletes data on {host} with your {account} account"),
            }
        }
        ("credential-redirect", [origin, .., target]) => {
            format!("Follows {} to {target}", host(origin))
        }
        ("route", [origin, ..]) => format!("Its actions change data on {}", host(origin)),
        ("critical-route" | "verified-route", [origin, ..]) => {
            format!("Acts on {} after you confirm it", host(origin))
        }
        ("workflows", _) => format!("{} workflows", asset(rest)),
        ("agents", _) => format!("{} agents", asset(rest)),
        ("connection", _) => {
            let (service, action) = rest.split_once(':').unwrap_or((rest, "more"));
            format!("Use {}: {action}", generator(service))
        }
        ("event-routing-routes", [service, limit]) => {
            format!("Follows up to {limit} sources on {}", generator(service))
        }
        ("event-routing", _) => {
            let (service, event) = rest.split_once(':').unwrap_or((rest, "more"));
            format!("Receives {event} events from {}", generator(service))
        }
        ("schedules-limit", _) => format!("Runs by itself on up to {rest} schedules"),
        ("schedules", _) => "Runs by itself on a schedule".into(),
        ("workspace", _) => format!("Commits and pushes code with your {rest} account"),
        ("harnesses-provider", _) => format!("Runs its own agents ({rest})"),
        ("tcp-port", _) => format!("Connects to servers on port {rest}"),
        ("tcp-dns-srv", _) => format!("Looks up DNS SRV records ({rest})"),
        ("sign-in-right", [_, provider, _, scope @ ..]) => {
            format!(
                "Asks {provider} for more of your account: {}",
                scope.join(" ")
            )
        }
        ("sign-in-server", [_, provider, _, server, ..]) => {
            format!("Uses your {provider} account with {server}")
        }
        ("agent-actions", _) => {
            let (group, label) = rest.rsplit_once(':').unwrap_or((rest, ""));
            let does = match label {
                "private" => "read private data",
                "reaches_people" => "reach other people",
                "spends" => "cost money",
                "permanent" => "cannot be undone",
                "security" => "change accounts or access",
                other => other,
            };
            format!("Its {group} actions {does}")
        }
        _ => format!("New right: {atom}"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::activation::{approval_requirement, ApprovalRequirement, AuthoritySet};
    use super::*;
    use chariox_app_package::Capabilities;
    use serde_json::json;

    fn of(value: serde_json::Value) -> AuthoritySet {
        AuthoritySet::of(&serde_json::from_value::<Capabilities>(value).unwrap(), &[])
    }

    /// Every kind of right has its own words; none falls back to the kernel's internal name.
    #[test]
    fn every_right_an_update_can_add_has_plain_words() {
        let nothing = of(json!({}));
        let everything = of(json!({
            "network": [
                {"origin": "https://api.example.com", "methods": ["GET", "POST"]},
                {"origin": "https://api.github.com", "methods": ["GET"], "credential": "github", "routes": [
                    {"method": "GET", "path": "/logs/{id}", "safety": "read", "redirectHosts": ["*.example.net"]}]}
            ],
            "clipboard": ["read", "write"],
            "externalFiles": ["user_selected", "user_folder"],
            "workflows": ["select", "read", "create", "update", "activate"],
            "agents": ["read"],
            "connections": [{"generator": "dev.chariox.slack", "actions": ["post"]}],
            "eventRouting": {"generator": "dev.chariox.github", "incoming": ["push"], "maxRoutes": 5},
            "schedules": {"incoming": ["tick"], "maxSchedules": 2},
            "workspace": {"credential": "github"},
            "harnesses": {"scope": "approved_folders", "providers": ["claude"]},
            "tcp": {"allowedPorts": [993], "allowDynamicHosts": true, "dnsSrvPrefixes": ["_imaps._tcp"],
                "requireTls": false, "allowStartTls": true},
            "signIn": [{"id": "google", "provider": "google", "credential": "mail-account",
                "scopes": ["mail"], "endpoints": [{"host": "imap.gmail.com", "port": 993}]}],
            "voice": ["listen", "speak", "duplex"],
            "deviceCamera": true, "deviceSound": true, "contacts": "read"
        }));
        let ApprovalRequirement::Prompt { added } =
            approval_requirement(Some(&nothing), &everything)
        else {
            panic!("new rights ask")
        };
        let lines = lines(&added);
        assert!(
            lines.iter().all(|line| !line.starts_with("New right")
                && !line.contains("https://")
                && (!line.contains('_') || line.contains("_imaps"))),
            "{lines:#?}"
        );
        for expected in [
            "Reads data from api.example.com",
            "Changes data on api.example.com",
            "Write to your clipboard",
            "Receives push events from GitHub",
            "Use this machine's camera",
            "Read your contacts",
        ] {
            assert!(
                lines.iter().any(|line| line == expected),
                "{expected}: {lines:#?}"
            );
        }
    }
}
