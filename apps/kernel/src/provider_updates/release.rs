//! The newest official release of an install, read from the registry its installer uses.
//! Read-only and bounded: one GET with a timeout, a capped body and no credentials.

use std::io::Read as _;
use std::time::Duration;

use serde::Deserialize;

use super::install::Ownership;

const TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = "chariox-kernel/provider-updates";
/// A Homebrew cask document is tens of kilobytes; anything far larger is not one.
const MAX_BODY_BYTES: u64 = 1024 * 1024;

/// Where releases are published: the official registries, or a local stand-in in tests.
#[derive(Debug, Clone)]
pub(crate) struct Registries {
    npm: String,
    homebrew: String,
    chariox_feed: String,
}

impl Registries {
    pub(crate) fn official() -> Self {
        Self {
            npm: "https://registry.npmjs.org".into(),
            homebrew: "https://formulae.brew.sh".into(),
            chariox_feed: super::chariox::official_feed_url(),
        }
    }

    pub(crate) fn chariox_feed_url(&self) -> &str {
        &self.chariox_feed
    }

    #[cfg(test)]
    pub(crate) fn at(base: &str) -> Self {
        Self {
            npm: base.into(),
            homebrew: base.into(),
            chariox_feed: format!("{}/latest.json", base.trim_end_matches('/')),
        }
    }
}

/// Whether an install has an official channel to check. Without proof of who installed it,
/// no release is known to be the right one.
pub(super) fn tracked(ownership: &Ownership) -> bool {
    !matches!(ownership, Ownership::Unknown)
}

/// The newest release of the install's channel, or why it could not be read.
pub(super) fn latest_release(
    registries: &Registries,
    ownership: &Ownership,
) -> Result<String, String> {
    match ownership {
        // `latest` is what the npm installer installs, and the default channel of Claude's
        // native updater.
        Ownership::Npm { package } => npm_dist_tag(registries, package, "latest"),
        Ownership::ClaudeNative => npm_dist_tag(registries, "@anthropic-ai/claude-code", "latest"),
        Ownership::HomebrewFormula { name } => {
            #[derive(Deserialize)]
            struct Formula {
                versions: FormulaVersions,
            }
            #[derive(Deserialize)]
            struct FormulaVersions {
                stable: String,
            }
            let formula: Formula =
                get_json(&format!("{}/api/formula/{name}.json", registries.homebrew))?;
            Ok(formula.versions.stable)
        }
        Ownership::HomebrewCask { name } => {
            #[derive(Deserialize)]
            struct Cask {
                version: String,
            }
            let cask: Cask = get_json(&format!("{}/api/cask/{name}.json", registries.homebrew))?;
            // `1.2.3,abcdef` carries the download's build id after the release.
            Ok(cask
                .version
                .split(',')
                .next()
                .unwrap_or_default()
                .to_string())
        }
        Ownership::CharioxSetup(setup) => {
            super::chariox::latest_release(&registries.chariox_feed, setup)
        }
        Ownership::Unknown => Err("nothing proves who installed this CLI".into()),
    }
}

fn npm_dist_tag(registries: &Registries, package: &str, tag: &str) -> Result<String, String> {
    let tags: std::collections::BTreeMap<String, String> =
        get_json(&format!("{}/-/package/{package}/dist-tags", registries.npm))?;
    tags.get(tag)
        .cloned()
        .ok_or_else(|| format!("{package} has no `{tag}` release"))
}

fn get_json<T: serde::de::DeserializeOwned>(url: &str) -> Result<T, String> {
    let response = crate::outbound_dial::agent_builder()
        .timeout(TIMEOUT)
        .build()
        .get(url)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("{url}: {error}"))?;
    let mut body = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|error| format!("{url}: {error}"))?;
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err(format!(
            "{url}: the answer is larger than {MAX_BODY_BYTES} bytes"
        ));
    }
    serde_json::from_slice(&body).map_err(|error| format!("{url}: {error}"))
}
