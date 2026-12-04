use super::assets::{self, AssetKind};
use super::position::is_position;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Set,
    Add,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Device {
    Desktop,
    Phone,
}

/// What an entry's path writes. `Theme` and `DockApp` are add-wins set
/// elements (add/remove); every other target is a newest-wins value (set).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Theme {
        theme: String,
    },
    ThemeName {
        theme: String,
    },
    ThemeBase {
        theme: String,
    },
    ThemeToken {
        theme: String,
        service: Option<String>,
        token: String,
    },
    /// `themes.<id>.assets.<fonts|cursors|tiles>.<name>`: a file of the theme.
    ThemeAsset {
        theme: String,
        kind: AssetKind,
        name: String,
    },
    Active,
    Override {
        theme: String,
        token: String,
    },
    DockApp {
        device: Device,
        app: String,
    },
    DockPosition {
        device: Device,
        app: String,
    },
    LayoutField {
        device: Device,
        field: String,
    },
}

/// An add-wins set element: a theme, or a dock app of one device kind.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Element {
    Theme(String),
    DockApp(Device, String),
}

impl Target {
    pub(crate) fn of(path: &str, op: Op) -> Option<Target> {
        let segments: Vec<&str> = path.split('.').collect();
        let valid = |segment: &&str| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        };
        if !segments.iter().all(valid) {
            return None;
        }
        let target = match_path(&segments)?;
        let is_element = matches!(target, Target::Theme { .. } | Target::DockApp { .. });
        (is_element == (op != Op::Set)).then_some(target)
    }

    /// The set element this target belongs to. A value written under an
    /// element counts as an add of it, so an edit keeps an element deleted
    /// elsewhere.
    pub(crate) fn element(&self) -> Option<Element> {
        match self {
            Target::Theme { theme }
            | Target::ThemeName { theme }
            | Target::ThemeBase { theme }
            | Target::ThemeToken { theme, .. }
            | Target::ThemeAsset { theme, .. } => Some(Element::Theme(theme.clone())),
            Target::DockApp { device, app } | Target::DockPosition { device, app } => {
                Some(Element::DockApp(*device, app.clone()))
            }
            Target::Active | Target::Override { .. } | Target::LayoutField { .. } => None,
        }
    }

    pub(crate) fn fits(&self, value: &Value) -> bool {
        match self {
            Target::ThemeName { .. } | Target::ThemeBase { .. } | Target::Active => {
                value.is_null() || value.is_string()
            }
            Target::DockPosition { .. } => value.as_str().is_some_and(is_position),
            Target::ThemeToken { .. } | Target::Override { .. } => assets::token_fits(value),
            Target::ThemeAsset { kind, .. } => kind.fits(value),
            Target::Theme { .. } | Target::DockApp { .. } | Target::LayoutField { .. } => true,
        }
    }
}

fn match_path(segments: &[&str]) -> Option<Target> {
    let owned = |segment: &str| segment.to_owned();
    match segments {
        ["themes", theme] => Some(Target::Theme {
            theme: owned(theme),
        }),
        ["themes", theme, "name"] => Some(Target::ThemeName {
            theme: owned(theme),
        }),
        ["themes", theme, "base"] => Some(Target::ThemeBase {
            theme: owned(theme),
        }),
        ["themes", theme, "tokens", "global", token] => Some(Target::ThemeToken {
            theme: owned(theme),
            service: None,
            token: owned(token),
        }),
        ["themes", theme, "tokens", "services", service, token] => Some(Target::ThemeToken {
            theme: owned(theme),
            service: Some(owned(service)),
            token: owned(token),
        }),
        ["themes", theme, "assets", kind, name] => Some(Target::ThemeAsset {
            theme: owned(theme),
            kind: AssetKind::of(kind)?,
            name: owned(name),
        }),
        ["appearance", "active"] => Some(Target::Active),
        ["appearance", "overrides", theme, token] => Some(Target::Override {
            theme: owned(theme),
            token: owned(token),
        }),
        ["layout", device, rest @ ..] => {
            let device = match *device {
                "desktop" => Device::Desktop,
                "phone" => Device::Phone,
                _ => return None,
            };
            match rest {
                ["dock", "apps", app] => Some(Target::DockApp {
                    device,
                    app: owned(app),
                }),
                ["dock", "apps", app, "position"] => Some(Target::DockPosition {
                    device,
                    app: owned(app),
                }),
                ["dock", ..] => None,
                [field] => Some(Target::LayoutField {
                    device,
                    field: owned(field),
                }),
                _ => None,
            }
        }
        _ => None,
    }
}
