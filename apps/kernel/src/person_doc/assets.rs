//! Asset references: a theme's images, fonts, cursors and tile art are files
//! named in the document by their content, `{sha256, size, type}`, and kept
//! beside it in each kernel's asset store (`crate::person_assets`). Only the
//! shape is checked here; the size limits are checked where a file enters,
//! never in a merge.
use serde_json::{Map, Value};

use super::stamp::count;

/// The three kinds of file a theme holds besides its image tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AssetKind {
    /// `{family, file, weight?}`.
    Font,
    /// `{file, hotspot: [x, y]}`.
    Cursor,
    /// An asset reference.
    Tile,
}

impl AssetKind {
    pub(crate) fn of(segment: &str) -> Option<AssetKind> {
        match segment {
            "fonts" => Some(AssetKind::Font),
            "cursors" => Some(AssetKind::Cursor),
            "tiles" => Some(AssetKind::Tile),
            _ => None,
        }
    }

    /// Null clears it; otherwise the value this kind of asset is.
    pub(crate) fn fits(self, value: &Value) -> bool {
        if value.is_null() {
            return true;
        }
        match self {
            AssetKind::Tile => is_asset_reference(value),
            AssetKind::Cursor => value.as_object().is_some_and(|cursor| {
                has_fields(cursor, &["file", "hotspot"])
                    && is_asset_reference(&cursor["file"])
                    && cursor["hotspot"].as_array().is_some_and(|point| {
                        point.len() == 2 && point.iter().all(|at| count(at).is_some())
                    })
            }),
            AssetKind::Font => value.as_object().is_some_and(|font| {
                (has_fields(font, &["family", "file"])
                    || has_fields(font, &["family", "file", "weight"]))
                    && is_asset_reference(&font["file"])
                    && font.iter().all(|(key, field)| {
                        key == "file" || field.as_str().is_some_and(|text| !text.is_empty())
                    })
            }),
        }
    }
}

/// A token value is a JSON object only when it is an asset reference: an
/// image token (`background-image`, `<prefix>background-image`) naming a file.
pub(crate) fn token_fits(value: &Value) -> bool {
    !value.is_object() || is_asset_reference(value)
}

/// `{sha256, size, type}`: the lowercase hex sha256 of the file's bytes, its
/// size in bytes (at least one), and its media type, `image/…` or `font/…`.
fn is_asset_reference(value: &Value) -> bool {
    let Some(reference) = value.as_object() else {
        return false;
    };
    has_fields(reference, &["sha256", "size", "type"])
        && reference["sha256"].as_str().is_some_and(is_sha256)
        && count(&reference["size"]).is_some_and(|size| size > 0)
        && reference["type"].as_str().is_some_and(is_media_type)
}

/// The file an asset or token value names, if it names one. Values were
/// checked when their entries were parsed.
pub(crate) fn referenced_hash(value: &Value) -> Option<&str> {
    let reference = value.get("file").unwrap_or(value);
    reference.get("sha256").and_then(Value::as_str)
}

pub(crate) fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_media_type(text: &str) -> bool {
    let Some((top, sub)) = text.split_once('/') else {
        return false;
    };
    matches!(top, "image" | "font")
        && sub
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && sub.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'+' | b'-')
        })
}

fn has_fields(object: &Map<String, Value>, fields: &[&str]) -> bool {
    object.len() == fields.len() && fields.iter().all(|field| object.contains_key(*field))
}
