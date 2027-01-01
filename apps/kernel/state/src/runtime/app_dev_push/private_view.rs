// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The private project contains editable source. Only its packed view travels
//! through signing and delivery, even when the backend was already compiled.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::collections::BTreeMap;

// Wire contract of encodeView in packages/app-view-host/bundle.mjs.
const PREFIX: &str = r#"<!doctype html><meta charset="utf-8"><script type="application/octet-stream" id="chariox-app-view">"#;
const SUFFIX: &str = "</script>";
const MAX_ENTRY: usize = 16 * 1024 * 1024;
const MAX_SOURCE: usize = (MAX_ENTRY - PREFIX.len() - SUFFIX.len()) / 4 * 3;
const TOO_LARGE: &str = "Reduce view.js or view.css to fit the 16 MiB packed App view limit.";

pub(super) fn pack(files: &mut BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let entry = "ui/index.html";
    if files.contains_key(entry) {
        return Err("Move the screen into bundle/ui/view.js and view.css and remove bundle/ui/index.html. The builder creates that entry.".into());
    }
    let mut take = |path: &str| {
        let bytes = files
            .remove(path)
            .ok_or_else(|| format!("Restore bundle/{path} and build again."))?;
        String::from_utf8(bytes)
            .map_err(|_| format!("Save bundle/{path} as UTF-8 and build again."))
    };
    let script = take("ui/view.js")?;
    let style = take("ui/view.css")?;
    if script.trim().is_empty() {
        return Err("Write the App screen in bundle/ui/view.js before building.".into());
    }
    if script.len() + style.len() > MAX_SOURCE {
        return Err(TOO_LARGE.into());
    }
    let source = serde_json::to_vec(&BTreeMap::from([
        ("rootId", "app"),
        ("schema", "chariox.app-view-source.v1"),
        ("script", script.as_str()),
        ("style", style.as_str()),
    ]))
    .map_err(|_| "Could not encode the App view. Check the source files and retry.")?;
    if source.len() > MAX_SOURCE {
        return Err(TOO_LARGE.into());
    }
    let mut document =
        String::with_capacity(PREFIX.len() + source.len().div_ceil(3) * 4 + SUFFIX.len());
    document.push_str(PREFIX);
    STANDARD.encode_string(source, &mut document);
    document.push_str(SUFFIX);
    files.insert(entry.to_owned(), document.into_bytes());
    Ok(())
}
