//! The token registry's copy for the kernel, `fixtures/appearance/registry.json`,
//! written by Cloud's `scripts/generate-appearance-registry.mjs` from the one
//! registry (`packages/terminal-os-model/src/tokens/`); Cloud's test fails while
//! this copy differs from what it writes.
use super::token_value::TokenType;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub const REGISTRY_JSON: &str = include_str!("../../../../../fixtures/appearance/registry.json");

#[derive(Debug, Deserialize)]
pub struct Registry {
    pub tokens: Vec<RegistryToken>,
    /// The stacking layers: fixed, not themeable.
    pub layers: BTreeMap<String, i32>,
    /// Each service with its own tokens, and the prefix of their names.
    pub services: BTreeMap<String, String>,
    /// The built-in themes (their token values are for the clients, which compile them in).
    pub themes: Vec<BuiltInTheme>,
    /// The theme a person who never chose one sees.
    pub default_theme: String,
    /// The built-in theme Reset look makes active for a light or a dark device.
    pub reset: ResetThemes,
}

#[derive(Debug, Deserialize)]
pub struct RegistryToken {
    pub name: String,
    pub layer: String,
    pub service: Option<String>,
    #[serde(rename = "type")]
    pub kind: TokenType,
    pub default: String,
    pub description: String,
}

#[derive(Debug, Deserialize)]
pub struct BuiltInTheme {
    pub id: String,
    pub name: String,
    pub base: Base,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Base {
    Light,
    Dark,
}

impl Base {
    pub fn of(text: &str) -> Option<Base> {
        match text {
            "light" => Some(Base::Light),
            "dark" => Some(Base::Dark),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Base::Light => "light",
            Base::Dark => "dark",
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ResetThemes {
    pub light: String,
    pub dark: String,
}

pub fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        serde_json::from_str(REGISTRY_JSON)
            .expect("fixtures/appearance/registry.json is the registry Cloud generates")
    })
}

impl Registry {
    pub fn token(&self, name: &str) -> Option<&RegistryToken> {
        self.tokens.iter().find(|token| token.name == name)
    }

    pub fn built_in(&self, id: &str) -> Option<&BuiltInTheme> {
        self.themes.iter().find(|theme| theme.id == id)
    }

    pub fn reset_theme(&self, base: Base) -> &str {
        match base {
            Base::Light => &self.reset.light,
            Base::Dark => &self.reset.dark,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_appearance_registry_fixture() {
        let reg = registry();
        assert!(!reg.tokens.is_empty());
        assert_eq!(reg.layers.get("z-behind"), Some(&-1));
        assert!(reg.layers.get("z-topmost").is_some_and(|&z| z > 0));
    }

    #[test]
    fn smallest_layer_may_be_negative() {
        let json = r#"{
            "tokens": [],
            "layers": { "z-behind": -10, "z-base": 0, "z-topmost": 900 },
            "services": {},
            "themes": [],
            "default_theme": "original",
            "reset": { "light": "original", "dark": "night" }
        }"#;
        let parsed: Registry = serde_json::from_str(json).expect("negative layer must parse");
        assert_eq!(parsed.layers.values().min(), Some(&-10));
        assert_eq!(parsed.layers.get("z-behind"), Some(&-10));
    }
}
