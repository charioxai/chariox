// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Who asks and where, in the words of the person: every card an App raises names the App and this machine.
use super::KernelRuntimeState;

/// The App's name and this machine's, as the person knows them. Never an id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRequestNames {
    pub app: String,
    pub machine: String,
}

impl AppRequestNames {
    /// The registered wording `key` of `card_type` with both names and `values` filled in.
    pub fn copy(&self, card_type: &str, key: &str, values: &[(&str, &str)]) -> String {
        let mut all = vec![
            ("app", self.app.as_str()),
            ("machine", self.machine.as_str()),
        ];
        all.extend_from_slice(values);
        super::calls_runtime::card_copy(card_type, key, &all)
    }
}

impl KernelRuntimeState {
    /// The App id and display name of an installed App. `None` while no release is active.
    pub async fn active_app_identity(
        &self,
        owner: &str,
        installation: &str,
    ) -> Option<(String, String)> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || {
            let installed = store.get_app_installation(&owner, &installation).ok()?;
            let name = installed.active?.release.display_name;
            let label = name
                .as_deref()
                .and_then(one_line_label)
                .unwrap_or_else(|| installed.app_id.clone());
            Some((installed.app_id, label))
        })
        .await
        .ok()
        .flatten()
    }

    /// The name of an installed App: its signed release's, else its App id. `None` while no release is active.
    pub async fn active_app_name(&self, owner: &str, installation: &str) -> Option<String> {
        self.active_app_identity(owner, installation)
            .await
            .map(|(_, label)| label)
    }

    pub async fn app_request_names(&self, owner: &str, installation: &str) -> AppRequestNames {
        self.names_of_app(
            self.active_app_name(owner, installation)
                .await
                .unwrap_or_else(|| "An App".to_owned()),
        )
    }

    pub fn names_of_app(&self, app: String) -> AppRequestNames {
        let machine = self.owned.config_projection.snapshot().machine_name();
        AppRequestNames {
            app,
            machine: machine
                .as_deref()
                .and_then(one_line_label)
                .unwrap_or_else(|| "this machine".to_owned()),
        }
    }
}

/// A name inside a trusted card: one bounded line, without
/// control or invisible format characters (bidi overrides and the like).
pub fn one_line_label(text: &str) -> Option<String> {
    let invisible = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let words: Vec<String> = text
        .split_whitespace()
        .map(|word| word.chars().filter(|c| !invisible(*c)).collect())
        .filter(|word: &String| !word.is_empty())
        .collect();
    let line = words.join(" ");
    match line.chars().count() {
        0 => None,
        count if count > 48 => Some(format!("{}…", line.chars().take(47).collect::<String>())),
        _ => Some(line),
    }
}
