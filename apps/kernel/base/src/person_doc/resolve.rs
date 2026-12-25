use super::assets::{referenced_hash, AssetKind};
use super::canonical::merge;
use super::entry::{Change, Entry};
use super::paths::{Device, Element, Target};
use super::stamp::Stamp;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The document every copy shows. Cleared values and removed set elements
/// (with their values) are left out.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedPersonDoc {
    pub themes: BTreeMap<String, ResolvedTheme>,
    pub appearance: ResolvedAppearance,
    pub layout: ResolvedLayouts,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedTheme {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub tokens: ResolvedTokens,
    pub assets: ResolvedThemeAssets,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedTokens {
    pub global: BTreeMap<String, Value>,
    pub services: BTreeMap<String, BTreeMap<String, Value>>,
}

/// The theme's files by name: `fonts` (`{family, file, weight?}`), `cursors`
/// (`{file, hotspot}`) and `tiles` (an asset reference per app id).
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedThemeAssets {
    pub fonts: BTreeMap<String, Value>,
    pub cursors: BTreeMap<String, Value>,
    pub tiles: BTreeMap<String, Value>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedAppearance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    pub overrides: BTreeMap<String, BTreeMap<String, Value>>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedLayouts {
    pub desktop: ResolvedLayout,
    pub phone: ResolvedLayout,
}

/// One device kind's section: its fields (dock hidden, panel width, pin,
/// filters, grouping, ...) beside its dock.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedLayout {
    #[serde(flatten)]
    pub fields: BTreeMap<String, Value>,
    pub dock: ResolvedDock,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedDock {
    pub apps: BTreeMap<String, ResolvedDockApp>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ResolvedDockApp {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
}

impl ResolvedPersonDoc {
    /// The sha256 of every file this document refers to: its themes' image
    /// tokens and files, and the image overrides. A kernel holds each of them
    /// (`missing` in `PersonDocSynced` names those it lacks), and its asset
    /// sweep keeps them.
    pub fn asset_hashes(&self) -> BTreeSet<String> {
        let themes = self.themes.values().flat_map(|theme| {
            let tokens = theme
                .tokens
                .global
                .values()
                .chain(theme.tokens.services.values().flat_map(BTreeMap::values));
            let assets = &theme.assets;
            tokens.chain(
                assets
                    .fonts
                    .values()
                    .chain(assets.cursors.values())
                    .chain(assets.tiles.values()),
            )
        });
        let overrides = self
            .appearance
            .overrides
            .values()
            .flat_map(BTreeMap::values);
        themes
            .chain(overrides)
            .filter_map(referenced_hash)
            .map(str::to_owned)
            .collect()
    }
}

#[derive(Default)]
struct Presence<'a> {
    adds: BTreeSet<&'a Stamp>,
    removed: BTreeSet<&'a Stamp>,
}

pub fn resolve(entries: &[Entry]) -> ResolvedPersonDoc {
    let entries = merge(entries, &[]);
    let mut newest: BTreeMap<&str, (&Target, &Value)> = BTreeMap::new();
    let mut presence: BTreeMap<Element, Presence> = BTreeMap::new();
    for entry in &entries {
        if let Change::Set(value) = &entry.change {
            newest.insert(&entry.path, (&entry.target, value));
        }
        let Some(element) = entry.target.element() else {
            continue;
        };
        let found = presence.entry(element).or_default();
        match &entry.change {
            Change::Remove(seen) => found.removed.extend(seen),
            Change::Set(_) | Change::Add => {
                found.adds.insert(&entry.stamp);
            }
        }
    }
    let mut document = ResolvedPersonDoc::default();
    for (element, found) in &presence {
        if found.adds.is_subset(&found.removed) {
            continue;
        }
        match element {
            Element::Theme(theme) => {
                document
                    .themes
                    .insert(theme.clone(), ResolvedTheme::default());
            }
            Element::DockApp(device, app) => {
                layout(&mut document, *device)
                    .dock
                    .apps
                    .insert(app.clone(), ResolvedDockApp::default());
            }
        }
    }
    for (target, value) in newest.into_values() {
        if !value.is_null() {
            place(&mut document, target, value);
        }
    }
    document
}

fn place(document: &mut ResolvedPersonDoc, target: &Target, value: &Value) {
    let text = || value.as_str().map(str::to_owned);
    match target {
        Target::ThemeName { theme } => {
            if let Some(found) = document.themes.get_mut(theme) {
                found.name = text();
            }
        }
        Target::ThemeBase { theme } => {
            if let Some(found) = document.themes.get_mut(theme) {
                found.base = text();
            }
        }
        Target::ThemeToken {
            theme,
            service,
            token,
        } => {
            if let Some(found) = document.themes.get_mut(theme) {
                let tokens = match service {
                    None => &mut found.tokens.global,
                    Some(service) => found.tokens.services.entry(service.clone()).or_default(),
                };
                tokens.insert(token.clone(), value.clone());
            }
        }
        Target::ThemeAsset { theme, kind, name } => {
            if let Some(found) = document.themes.get_mut(theme) {
                let assets = &mut found.assets;
                let files = match kind {
                    AssetKind::Font => &mut assets.fonts,
                    AssetKind::Cursor => &mut assets.cursors,
                    AssetKind::Tile => &mut assets.tiles,
                };
                files.insert(name.clone(), value.clone());
            }
        }
        Target::Active => document.appearance.active = text(),
        Target::Override { theme, token } => {
            document
                .appearance
                .overrides
                .entry(theme.clone())
                .or_default()
                .insert(token.clone(), value.clone());
        }
        Target::DockPosition { device, app } => {
            if let Some(found) = layout(document, *device).dock.apps.get_mut(app) {
                found.position = text();
            }
        }
        Target::LayoutField { device, field } => {
            layout(document, *device)
                .fields
                .insert(field.clone(), value.clone());
        }
        Target::Theme { .. } | Target::DockApp { .. } => {}
    }
}

fn layout(document: &mut ResolvedPersonDoc, device: Device) -> &mut ResolvedLayout {
    match device {
        Device::Desktop => &mut document.layout.desktop,
        Device::Phone => &mut document.layout.phone,
    }
}
