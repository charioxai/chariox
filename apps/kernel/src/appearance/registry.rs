//! The token registry's copy for the kernel, `fixtures/appearance/registry.json`,
//! written by Cloud's `scripts/generate-appearance-registry.mjs` from the one
//! registry (`packages/terminal-os-model/src/tokens/`); Cloud's test fails while
//! this copy differs from what it writes.
use super::token_value::TokenType;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub(super) const REGISTRY_JSON: &str =
    include_str!("../../../../fixtures/appearance/registry.json");

#[derive(Debug, Deserialize)]
pub(crate) struct Registry {
    pub(crate) tokens: Vec<RegistryToken>,
    /// The stacking layers: fixed, not themeable.
    pub(crate) layers: BTreeMap<String, u32>,
    /// Each service with its own tokens, and the prefix of their names.
    pub(crate) services: BTreeMap<String, String>,
    /// The eight built-in themes (their token values are for the clients, which compile them in).
    pub(crate) themes: Vec<BuiltInTheme>,
    /// The theme a person who never chose one sees.
    pub(crate) default_theme: String,
    /// The built-in theme Reset look makes active for a light or a dark device.
    pub(crate) reset: ResetThemes,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RegistryToken {
    pub(crate) name: String,
    pub(crate) layer: String,
    pub(crate) service: Option<String>,
    #[serde(rename = "type")]
    pub(crate) kind: TokenType,
    pub(crate) default: String,
    pub(crate) description: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct BuiltInTheme {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) base: Base,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Base {
    Light,
    Dark,
}

impl Base {
    pub(crate) fn of(text: &str) -> Option<Base> {
        match text {
            "light" => Some(Base::Light),
            "dark" => Some(Base::Dark),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Base::Light => "light",
            Base::Dark => "dark",
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ResetThemes {
    pub(crate) light: String,
    pub(crate) dark: String,
}

pub(crate) fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        serde_json::from_str(REGISTRY_JSON)
            .expect("fixtures/appearance/registry.json is the registry Cloud generates")
    })
}

impl Registry {
    pub(crate) fn token(&self, name: &str) -> Option<&RegistryToken> {
        self.tokens.iter().find(|token| token.name == name)
    }

    pub(crate) fn built_in(&self, id: &str) -> Option<&BuiltInTheme> {
        self.themes.iter().find(|theme| theme.id == id)
    }

    pub(crate) fn reset_theme(&self, base: Base) -> &str {
        match base {
            Base::Light => &self.reset.light,
            Base::Dark => &self.reset.dark,
        }
    }
}
