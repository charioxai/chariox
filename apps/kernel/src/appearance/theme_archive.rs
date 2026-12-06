//! `.chariox-theme` ZIP archive packaging and validation for `chariox.appearance_export` and
//! `chariox.appearance_import` (agents/l18plan/PLAN.md B.4 & B.8).
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write as _};

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::asset_sniff::{sniff_person_asset_bytes, PersonAssetMime};
use super::edit::HeldCopy;
use super::registry::registry;
use super::token_value::fits;
use crate::local::{PERSON_ASSETS_MAX_TOTAL_BYTES, PERSON_ASSET_MAX_BYTES};
use crate::person_assets::PersonAssetStore;
use crate::person_doc::{self, Entry, Stamp};

const MAX_THEME_JSON_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const ZIP_LOCAL_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;

pub(crate) struct ExportedTheme {
    pub(crate) theme_id: String,
    pub(crate) asset_count: usize,
    pub(crate) zip_bytes: Vec<u8>,
}

pub(crate) struct ValidatedThemeImport {
    pub(crate) requested_id: String,
    pub(crate) name: String,
    pub(crate) base: String,
    pub(crate) global_tokens: BTreeMap<String, Value>,
    pub(crate) service_tokens: BTreeMap<String, BTreeMap<String, Value>>,
    pub(crate) fonts: BTreeMap<String, Value>,
    pub(crate) cursors: BTreeMap<String, Value>,
    pub(crate) tiles: BTreeMap<String, Value>,
    pub(crate) blobs: Vec<(String, Vec<u8>)>,
}

/// Builds a `.chariox-theme` ZIP archive for `theme_id` (or the active theme when omitted).
/// Reads every referenced asset from `assets`; fails naming every missing hash without writing
/// anything if any referenced asset is absent.
pub(crate) fn export_theme_archive(
    copy: &HeldCopy,
    requested_theme_id: Option<&str>,
    assets: &PersonAssetStore,
) -> Result<ExportedTheme, (String, Vec<String>)> {
    let theme_id = requested_theme_id.unwrap_or_else(|| copy.active_theme());
    let doc = copy.document();
    let own = doc.themes.get(theme_id);
    let built_in = registry().built_in(theme_id);
    if own.is_none() && built_in.is_none() {
        let built_in_ids: Vec<&str> = registry().themes.iter().map(|t| t.id.as_str()).collect();
        let own_ids: Vec<&str> = doc.themes.keys().map(String::as_str).collect();
        return Err((
            "unknown_theme".into(),
            vec![format!(
                "theme: \"{theme_id}\" is neither a built-in theme ({}) nor one of the person's own themes ({}).",
                built_in_ids.join(", "),
                if own_ids.is_empty() {
                    "none".to_owned()
                } else {
                    own_ids.join(", ")
                }
            )],
        ));
    }

    let (name, base) = if let Some(resolved) = own {
        (
            resolved.name.clone().unwrap_or_else(|| theme_id.to_owned()),
            resolved.base.clone().unwrap_or_else(|| "dark".to_owned()),
        )
    } else {
        let b = built_in.expect("checked above");
        (b.name.clone(), b.base.as_str().to_owned())
    };

    // Resolve the effective token maps first (own theme + overrides on `theme_id`) so superseded
    // image overrides never leak orphaned asset hashes into the ZIP.
    let mut global_raw: BTreeMap<String, Value> = BTreeMap::new();
    let mut service_raw: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    let mut fonts_out = Map::new();
    let mut cursors_out = Map::new();
    let mut tiles_out = Map::new();
    // zip_path -> sha256
    let mut asset_files: BTreeMap<String, String> = BTreeMap::new();

    if let Some(resolved) = own {
        for (token, value) in &resolved.tokens.global {
            global_raw.insert(token.clone(), value.clone());
        }
        for (service, map) in &resolved.tokens.services {
            let entry = service_raw.entry(service.clone()).or_default();
            for (token, value) in map {
                entry.insert(token.clone(), value.clone());
            }
        }
        for (key, font) in &resolved.assets.fonts {
            if let Some(obj) = font.as_object() {
                if let Some((sha256, mime)) = obj.get("file").and_then(asset_ref_parts) {
                    let rel = format!("fonts/{key}.{}", ext_for_mime(mime));
                    asset_files.insert(rel.clone(), sha256.to_owned());
                    let mut out = obj.clone();
                    out.insert("file".into(), Value::String(rel));
                    fonts_out.insert(key.clone(), Value::Object(out));
                }
            }
        }
        for (role, cursor) in &resolved.assets.cursors {
            if let Some(obj) = cursor.as_object() {
                if let Some((sha256, mime)) = obj.get("file").and_then(asset_ref_parts) {
                    let rel = format!("cursors/{role}.{}", ext_for_mime(mime));
                    asset_files.insert(rel.clone(), sha256.to_owned());
                    let mut out = obj.clone();
                    out.insert("file".into(), Value::String(rel));
                    cursors_out.insert(role.clone(), Value::Object(out));
                }
            }
        }
        for (app, tile) in &resolved.assets.tiles {
            if let Some((sha256, mime)) = asset_ref_parts(tile) {
                let rel = format!("tiles/{app}.{}", ext_for_mime(mime));
                asset_files.insert(rel.clone(), sha256.to_owned());
                tiles_out.insert(app.clone(), Value::String(rel));
            }
        }
    }

    // Fold any overrides on `theme_id` into the effective token maps so customizations travel with it.
    if let Some(overrides) = doc.appearance.overrides.get(theme_id) {
        for (name, value) in overrides {
            if name == "background-image" {
                if value.is_null() {
                    global_raw.remove(name);
                } else {
                    global_raw.insert(name.clone(), value.clone());
                }
                continue;
            }
            if let Some(service) = service_for_image_override(name) {
                if value.is_null() {
                    if let Some(map) = service_raw.get_mut(service) {
                        map.remove("background-image");
                    }
                } else {
                    service_raw
                        .entry(service.to_owned())
                        .or_default()
                        .insert("background-image".to_owned(), value.clone());
                }
                continue;
            }
            if let Some(token) = registry().token(name) {
                if let Some(service) = &token.service {
                    if let Some(prefix) = registry().services.get(service) {
                        if let Some(short) = name.strip_prefix(prefix) {
                            if value.is_null() {
                                if let Some(map) = service_raw.get_mut(service) {
                                    map.remove(short);
                                }
                            } else {
                                service_raw
                                    .entry(service.clone())
                                    .or_default()
                                    .insert(short.to_owned(), value.clone());
                            }
                            continue;
                        }
                    }
                }
                if value.is_null() {
                    global_raw.remove(name);
                } else {
                    global_raw.insert(name.clone(), value.clone());
                }
            }
        }
    }

    let mut global_tokens = Map::new();
    for (token, value) in global_raw {
        if let Some((sha256, mime)) = asset_ref_parts(&value) {
            let rel = if token == "background-image" {
                format!("background.{}", ext_for_mime(mime))
            } else {
                format!("images/{token}.{}", ext_for_mime(mime))
            };
            asset_files.insert(rel.clone(), sha256.to_owned());
            global_tokens.insert(token, Value::String(rel));
        } else {
            global_tokens.insert(token, value);
        }
    }

    let mut service_tokens: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for (service, map) in service_raw {
        if map.is_empty() {
            continue;
        }
        let entry = service_tokens.entry(service.clone()).or_default();
        for (token, value) in map {
            if let Some((sha256, mime)) = asset_ref_parts(&value) {
                let rel = format!("images/{service}-{token}.{}", ext_for_mime(mime));
                asset_files.insert(rel.clone(), sha256.to_owned());
                entry.insert(token, Value::String(rel));
            } else {
                entry.insert(token, value);
            }
        }
    }

    // Verify and read every referenced asset before building the ZIP.
    let mut missing = Vec::new();
    let mut read_errors = Vec::new();
    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(asset_files.len() + 1);
    for (zip_path, sha256) in &asset_files {
        match assets.read_all(sha256) {
            Ok(bytes) => entries.push((zip_path.clone(), bytes)),
            Err(error) => {
                let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
                if mapped.code == crate::person_assets::NOT_FOUND {
                    missing.push(format!("missing asset {sha256} ({zip_path})"));
                } else {
                    read_errors.push(format!("asset {sha256} ({zip_path}): {error}"));
                }
            }
        }
    }
    if !missing.is_empty() || !read_errors.is_empty() {
        let mut problems = missing;
        problems.extend(read_errors);
        return Err(("missing_assets".into(), problems));
    }

    let mut tokens_obj = Map::new();
    tokens_obj.insert("global".into(), Value::Object(global_tokens));
    if !service_tokens.is_empty() {
        let services_val: Map<String, Value> = service_tokens
            .into_iter()
            .map(|(svc, map)| (svc, Value::Object(map)))
            .collect();
        tokens_obj.insert("services".into(), Value::Object(services_val));
    }

    let mut manifest = Map::new();
    manifest.insert("schema".into(), json!(1));
    manifest.insert("id".into(), Value::String(theme_id.to_owned()));
    manifest.insert("name".into(), Value::String(name));
    manifest.insert("base".into(), Value::String(base));
    manifest.insert("tokens".into(), Value::Object(tokens_obj));

    let mut assets_obj = Map::new();
    if !fonts_out.is_empty() {
        assets_obj.insert("fonts".into(), Value::Object(fonts_out));
    }
    if !cursors_out.is_empty() {
        assets_obj.insert("cursors".into(), Value::Object(cursors_out));
    }
    if !tiles_out.is_empty() {
        assets_obj.insert("tiles".into(), Value::Object(tiles_out));
    }
    if !assets_obj.is_empty() {
        manifest.insert("assets".into(), Value::Object(assets_obj));
    }

    let theme_json = serde_json::to_vec_pretty(&Value::Object(manifest))
        .expect("theme manifest serializes to JSON");
    let asset_count = entries.len();
    let mut zip_entries = Vec::with_capacity(asset_count + 1);
    zip_entries.push(("theme.json".to_owned(), theme_json));
    zip_entries.extend(entries);
    let zip_bytes = build_zip(&zip_entries);

    Ok(ExportedTheme {
        theme_id: theme_id.to_owned(),
        asset_count,
        zip_bytes,
    })
}

/// Validates a `.chariox-theme` ZIP buffer completely (schema, tokens against the registry, every
/// asset's magic bytes and SVG safety, 64 MiB per-file cap, and 2 GiB total store cap) without
/// writing anything. Returns every problem found when anything is invalid.
pub(crate) fn parse_and_validate_theme_archive(
    zip_bytes: &[u8],
    store: &PersonAssetStore,
) -> Result<ValidatedThemeImport, Vec<String>> {
    let archive = ZipArchive::parse(zip_bytes).map_err(|reason| {
        vec![format!(
            "Archive is not a valid .chariox-theme ZIP: {reason}"
        )]
    })?;

    let theme_raw = archive
        .read_entry("theme.json", MAX_THEME_JSON_BYTES)
        .map_err(|reason| vec![format!("theme.json: {reason}")])?;
    let manifest: Value = serde_json::from_slice(&theme_raw)
        .map_err(|error| vec![format!("theme.json is not valid JSON: {error}")])?;
    let Some(root) = manifest.as_object() else {
        return Err(vec!["The theme is not a JSON object.".into()]);
    };

    let mut problems = Vec::new();
    for key in root.keys() {
        if !matches!(
            key.as_str(),
            "schema" | "id" | "name" | "base" | "tokens" | "assets"
        ) {
            problems.push(format!("theme.json: unknown field \"{key}\"."));
        }
    }

    if root.get("schema").and_then(Value::as_u64) != Some(1) {
        let given = root.get("schema").unwrap_or(&Value::Null);
        problems.push(format!(
            "The theme's schema is {given}; this version reads schema 1."
        ));
    }

    let requested_id = match root.get("id").and_then(Value::as_str) {
        Some(id) if is_theme_slug(id) => id.to_owned(),
        _ => {
            problems.push("The theme's id must be lowercase letters, digits and dashes.".into());
            String::new()
        }
    };

    let name = match root.get("name").and_then(Value::as_str) {
        Some(text) if !text.trim().is_empty() => text.to_owned(),
        _ => {
            problems.push("The theme has no name.".into());
            String::new()
        }
    };

    let base = match root.get("base").and_then(Value::as_str) {
        Some("light") => "light".to_owned(),
        Some("dark") => "dark".to_owned(),
        _ => {
            let given = root.get("base").unwrap_or(&Value::Null);
            problems.push(format!(
                "The theme's base is {given}; it must be \"light\" or \"dark\"."
            ));
            String::new()
        }
    };

    let mut global_tokens = BTreeMap::new();
    let mut service_tokens: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    let mut fonts = BTreeMap::new();
    let mut cursors = BTreeMap::new();
    let mut tiles = BTreeMap::new();
    let mut asset_budget = AssetBudget::new(PERSON_ASSETS_MAX_TOTAL_BYTES);

    match root.get("tokens") {
        Some(Value::Object(tokens_obj)) => {
            for layer in tokens_obj.keys() {
                if layer != "global" && layer != "services" {
                    problems.push(format!("tokens: \"{layer}\" is not a token layer."));
                }
            }
            if let Some(global) = tokens_obj.get("global") {
                match global.as_object() {
                    Some(map) => {
                        for (key, value) in map {
                            if key == "background-image" {
                                if let Some(resolved) = validate_image_token_value(
                                    &archive,
                                    value,
                                    &format!("tokens.global.{key}"),
                                    &mut asset_budget,
                                    &mut problems,
                                ) {
                                    global_tokens.insert(key.clone(), resolved);
                                }
                                continue;
                            }
                            let token = registry()
                                .token(key)
                                .filter(|token| token.layer == "global");
                            let Some(token) = token else {
                                problems.push(format!("tokens.global: \"{key}\" is not a token."));
                                continue;
                            };
                            match value.as_str() {
                                Some(text) if fits(token.kind, text) => {
                                    global_tokens.insert(key.clone(), value.clone());
                                }
                                _ => problems.push(format!(
                                    "tokens.global: \"{key}\" must be {}; {value} is not.",
                                    token.kind.described()
                                )),
                            }
                        }
                    }
                    None => {
                        problems.push("tokens.global must be an object of token values.".into())
                    }
                }
            }
            if let Some(services_val) = tokens_obj.get("services") {
                match services_val.as_object() {
                    Some(services_map) => {
                        for (service_id, svc_tokens) in services_map {
                            let Some(prefix) = registry().services.get(service_id) else {
                                problems.push(format!(
                                    "tokens.services: \"{service_id}\" is not a service."
                                ));
                                continue;
                            };
                            let Some(map) = svc_tokens.as_object() else {
                                problems.push(format!(
                                    "tokens.services.{service_id} must be an object of token values."
                                ));
                                continue;
                            };
                            let out = service_tokens.entry(service_id.clone()).or_default();
                            for (key, value) in map {
                                if key == "background-image" {
                                    if let Some(resolved) = validate_image_token_value(
                                        &archive,
                                        value,
                                        &format!("tokens.services.{service_id}.{key}"),
                                        &mut asset_budget,
                                        &mut problems,
                                    ) {
                                        out.insert(key.clone(), resolved);
                                    }
                                    continue;
                                }
                                let full_name = format!("{prefix}{key}");
                                let token = registry().token(&full_name).filter(|token| {
                                    token.service.as_deref() == Some(service_id.as_str())
                                });
                                let Some(token) = token else {
                                    problems.push(format!(
                                        "tokens.services.{service_id}: \"{key}\" is not a token."
                                    ));
                                    continue;
                                };
                                match value.as_str() {
                                    Some(text) if fits(token.kind, text) => {
                                        out.insert(key.clone(), value.clone());
                                    }
                                    _ => problems.push(format!(
                                        "tokens.services.{service_id}: \"{key}\" must be {}; {value} is not.",
                                        token.kind.described()
                                    )),
                                }
                            }
                        }
                    }
                    None => problems.push("tokens.services must be an object of services.".into()),
                }
            }
        }
        _ => problems.push("The theme has no tokens object.".into()),
    }

    if let Some(assets_val) = root.get("assets") {
        match assets_val.as_object() {
            Some(assets_obj) => {
                for key in assets_obj.keys() {
                    if !matches!(key.as_str(), "fonts" | "cursors" | "tiles" | "background") {
                        problems.push(format!("assets: \"{key}\" is not a theme asset section."));
                    }
                }
                if let Some(bg) = assets_obj.get("background") {
                    match bg.as_object() {
                        Some(obj) => match obj.get("file").and_then(Value::as_str) {
                            Some(rel) => {
                                if let Some(asset_ref) = validate_zip_asset(
                                    &archive,
                                    rel,
                                    "image/*",
                                    "assets.background",
                                    &mut asset_budget,
                                    &mut problems,
                                ) {
                                    global_tokens
                                        .entry("background-image".into())
                                        .or_insert(asset_ref);
                                }
                            }
                            None => problems.push(
                                "assets.background.file must be a relative file path.".into(),
                            ),
                        },
                        None => problems.push("assets.background must be an object.".into()),
                    }
                }
                if let Some(fonts_val) = assets_obj.get("fonts") {
                    validate_fonts_section(
                        &archive,
                        fonts_val,
                        &mut fonts,
                        &mut asset_budget,
                        &mut problems,
                    );
                }
                if let Some(cursors_val) = assets_obj.get("cursors") {
                    validate_cursors_section(
                        &archive,
                        cursors_val,
                        &mut cursors,
                        &mut asset_budget,
                        &mut problems,
                    );
                }
                if let Some(tiles_val) = assets_obj.get("tiles") {
                    validate_tiles_section(
                        &archive,
                        tiles_val,
                        &mut tiles,
                        &mut asset_budget,
                        &mut problems,
                    );
                }
            }
            None => problems.push("assets must be an object.".into()),
        }
    }

    // Check total 2 GiB cap against the asset store before accepting the import.
    let batch_sizes: Vec<(String, u64)> = asset_budget
        .blobs
        .iter()
        .map(|(sha256, bytes)| (sha256.clone(), bytes.len() as u64))
        .collect();
    if let Err(error) = store.check_room_for_batch(&batch_sizes) {
        problems.push(error.to_string());
    }

    if !problems.is_empty() {
        return Err(problems);
    }

    Ok(ValidatedThemeImport {
        requested_id,
        name,
        base,
        global_tokens,
        service_tokens,
        fonts,
        cursors,
        tiles,
        blobs: asset_budget.blobs.into_iter().collect(),
    })
}

/// Allocates a non-colliding own theme slug (never mutating a built-in, existing, or previously
/// removed theme whose historical entries still live in the append-only person document).
pub(crate) fn allocate_theme_id(copy: &HeldCopy, requested_id: &str) -> String {
    let mut historical: BTreeSet<&str> = BTreeSet::new();
    for entry in copy.entries() {
        let mut parts = entry.path().split('.');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("themes"), Some(id), _) if !id.is_empty() => {
                historical.insert(id);
            }
            (Some("appearance"), Some("overrides"), Some(id)) if !id.is_empty() => {
                historical.insert(id);
            }
            _ => {}
        }
    }
    let collides = |candidate: &str| {
        registry().built_in(candidate).is_some()
            || copy.document().themes.contains_key(candidate)
            || historical.contains(candidate)
    };
    if !collides(requested_id) {
        return requested_id.to_owned();
    }
    let mut suffix = 2u64;
    loop {
        let candidate = format!("{requested_id}-{suffix}");
        if !collides(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Builds the person-document entries for an imported own theme: `op: "add"` on `themes.<id>`
/// followed by `op: "set"` entries for every field, token and asset reference.
pub(crate) fn plan_import_entries(
    copy: &HeldCopy,
    theme_id: &str,
    imported: &ValidatedThemeImport,
    replica: &str,
    now_ms: u64,
    by: &str,
) -> Result<Vec<Entry>, String> {
    let newest = copy.entries().last().map(Entry::stamp);
    let mut clock = Stamp {
        ms: newest.map_or(0, |stamp| stamp.ms),
        n: newest.map_or(0, |stamp| stamp.n),
        r: replica.to_owned(),
    };
    let mut entries = Vec::new();
    let mut push = |input: Value| -> Result<(), String> {
        entries.push(Entry::parse(&input).map_err(|refusal| refusal.to_string())?);
        Ok(())
    };

    clock = person_doc::next(&clock, now_ms);
    push(json!({
        "by": by,
        "op": "add",
        "path": format!("themes.{theme_id}"),
        "stamp": {"ms": clock.ms, "n": clock.n, "r": clock.r},
    }))?;

    let mut set = |path: String, value: Value| -> Result<(), String> {
        clock = person_doc::next(&clock, now_ms);
        push(json!({
            "by": by,
            "op": "set",
            "path": path,
            "stamp": {"ms": clock.ms, "n": clock.n, "r": clock.r},
            "value": value,
        }))
    };

    set(
        format!("themes.{theme_id}.name"),
        Value::String(imported.name.clone()),
    )?;
    set(
        format!("themes.{theme_id}.base"),
        Value::String(imported.base.clone()),
    )?;
    for (token, value) in &imported.global_tokens {
        set(
            format!("themes.{theme_id}.tokens.global.{token}"),
            value.clone(),
        )?;
    }
    for (service, tokens) in &imported.service_tokens {
        for (token, value) in tokens {
            set(
                format!("themes.{theme_id}.tokens.services.{service}.{token}"),
                value.clone(),
            )?;
        }
    }
    for (name, value) in &imported.fonts {
        set(
            format!("themes.{theme_id}.assets.fonts.{name}"),
            value.clone(),
        )?;
    }
    for (role, value) in &imported.cursors {
        set(
            format!("themes.{theme_id}.assets.cursors.{role}"),
            value.clone(),
        )?;
    }
    for (app, value) in &imported.tiles {
        set(
            format!("themes.{theme_id}.assets.tiles.{app}"),
            value.clone(),
        )?;
    }

    Ok(entries)
}

struct AssetBudget {
    blobs: BTreeMap<String, Vec<u8>>,
    by_path: BTreeMap<String, (PersonAssetMime, Value)>,
    total_bytes: u64,
    max_total_bytes: u64,
}

impl AssetBudget {
    fn new(max_total_bytes: u64) -> Self {
        Self {
            blobs: BTreeMap::new(),
            by_path: BTreeMap::new(),
            total_bytes: 0,
            max_total_bytes,
        }
    }
}

fn validate_image_token_value(
    archive: &ZipArchive<'_>,
    value: &Value,
    where_label: &str,
    budget: &mut AssetBudget,
    problems: &mut Vec<String>,
) -> Option<Value> {
    let Some(text) = value.as_str() else {
        problems.push(format!(
            "{where_label}: expected a relative image path, \"none\", or a builtin: value."
        ));
        return None;
    };
    if text == "none" || text.starts_with("builtin:") {
        return Some(Value::String(text.to_owned()));
    }
    validate_zip_asset(archive, text, "image/*", where_label, budget, problems)
}

fn validate_fonts_section(
    archive: &ZipArchive<'_>,
    value: &Value,
    out: &mut BTreeMap<String, Value>,
    budget: &mut AssetBudget,
    problems: &mut Vec<String>,
) {
    let mut validate_one = |key: String, item: &Value, label: &str| {
        if !is_path_segment(&key) {
            problems.push(format!(
                "{label}: \"{key}\" is not a valid asset name (letters, digits, _ and -)."
            ));
            return;
        }
        let Some(obj) = item.as_object() else {
            problems.push(format!("{label}: font entry must be an object."));
            return;
        };
        for field in obj.keys() {
            if !matches!(field.as_str(), "family" | "file" | "weight") {
                problems.push(format!("{label}: unknown field \"{field}\"."));
            }
        }
        let family = match obj.get("family").and_then(Value::as_str) {
            Some(text) if !text.trim().is_empty() => text.to_owned(),
            _ => {
                problems.push(format!("{label}: missing non-empty \"family\"."));
                return;
            }
        };
        let weight = match obj.get("weight") {
            None => None,
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
            _ => {
                problems.push(format!("{label}: \"weight\" must be a non-empty string."));
                return;
            }
        };
        let Some(rel) = obj.get("file").and_then(Value::as_str) else {
            problems.push(format!("{label}: missing relative \"file\" path."));
            return;
        };
        if let Some(asset_ref) = validate_zip_asset(archive, rel, "font/*", label, budget, problems)
        {
            let mut font_val = Map::new();
            font_val.insert("family".into(), Value::String(family));
            font_val.insert("file".into(), asset_ref);
            if let Some(weight) = weight {
                font_val.insert("weight".into(), Value::String(weight));
            }
            out.insert(key, Value::Object(font_val));
        }
    };

    match value {
        Value::Object(map) => {
            for (key, item) in map {
                validate_one(key.clone(), item, &format!("assets.fonts.{key}"));
            }
        }
        Value::Array(items) => {
            let mut used = BTreeSet::new();
            for (index, item) in items.iter().enumerate() {
                let raw_slug = item
                    .get("family")
                    .and_then(Value::as_str)
                    .map(slugify)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("font-{index}"));
                let mut key = raw_slug.clone();
                let mut n = 2usize;
                while !used.insert(key.clone()) {
                    key = format!("{raw_slug}-{n}");
                    n += 1;
                }
                validate_one(key, item, &format!("assets.fonts[{index}]"));
            }
        }
        _ => problems.push("assets.fonts must be an object or array of font entries.".into()),
    }
}

fn validate_cursors_section(
    archive: &ZipArchive<'_>,
    value: &Value,
    out: &mut BTreeMap<String, Value>,
    budget: &mut AssetBudget,
    problems: &mut Vec<String>,
) {
    let Some(map) = value.as_object() else {
        problems.push("assets.cursors must be an object.".into());
        return;
    };
    for (role, item) in map {
        let label = format!("assets.cursors.{role}");
        if !is_path_segment(role) {
            problems.push(format!(
                "{label}: \"{role}\" is not a valid cursor name (letters, digits, _ and -)."
            ));
            continue;
        }
        let Some(obj) = item.as_object() else {
            problems.push(format!("{label}: cursor entry must be an object."));
            continue;
        };
        for field in obj.keys() {
            if !matches!(field.as_str(), "file" | "hotspot") {
                problems.push(format!("{label}: unknown field \"{field}\"."));
            }
        }
        let hotspot = match obj.get("hotspot").and_then(Value::as_array) {
            Some(pair)
                if pair.len() == 2
                    && pair
                        .iter()
                        .all(|v| v.as_u64().is_some_and(|n| n <= MAX_SAFE_INTEGER)) =>
            {
                Value::Array(pair.clone())
            }
            _ => {
                problems.push(format!(
                    "{label}: \"hotspot\" must be [x, y] of non-negative integers up to {MAX_SAFE_INTEGER}."
                ));
                continue;
            }
        };
        let Some(rel) = obj.get("file").and_then(Value::as_str) else {
            problems.push(format!("{label}: missing relative \"file\" path."));
            continue;
        };
        if let Some(asset_ref) =
            validate_zip_asset(archive, rel, "image/*", &label, budget, problems)
        {
            out.insert(role.clone(), json!({"file": asset_ref, "hotspot": hotspot}));
        }
    }
}

fn validate_tiles_section(
    archive: &ZipArchive<'_>,
    value: &Value,
    out: &mut BTreeMap<String, Value>,
    budget: &mut AssetBudget,
    problems: &mut Vec<String>,
) {
    let Some(map) = value.as_object() else {
        problems.push("assets.tiles must be an object.".into());
        return;
    };
    for (app, item) in map {
        let label = format!("assets.tiles.{app}");
        if !is_path_segment(app) {
            problems.push(format!(
                "{label}: \"{app}\" is not a valid tile name (letters, digits, _ and -)."
            ));
            continue;
        }
        let Some(rel) = item.as_str() else {
            problems.push(format!("{label}: expected a relative image path."));
            continue;
        };
        if let Some(asset_ref) =
            validate_zip_asset(archive, rel, "image/*", &label, budget, problems)
        {
            out.insert(app.clone(), asset_ref);
        }
    }
}

fn validate_zip_asset(
    archive: &ZipArchive<'_>,
    rel_path: &str,
    expected_category: &str,
    where_label: &str,
    budget: &mut AssetBudget,
    problems: &mut Vec<String>,
) -> Option<Value> {
    if !is_safe_zip_rel_path(rel_path) {
        problems.push(format!(
            "{where_label} ({rel_path}): asset path must be a relative path inside the archive (no URLs or '..')."
        ));
        return None;
    }
    if let Some((mime, cached_ref)) = budget.by_path.get(rel_path) {
        let category_ok = match expected_category {
            "image/*" => mime.is_image(),
            "font/*" => mime.is_font(),
            _ => true,
        };
        if !category_ok {
            problems.push(format!(
                "{where_label} ({rel_path}): File contents are {}, not {expected_category}.",
                mime.as_str()
            ));
            return None;
        }
        return Some(cached_ref.clone());
    }
    let Some(entry) = archive.entry(rel_path) else {
        problems.push(format!(
            "{where_label} ({rel_path}): file is missing from the archive."
        ));
        return None;
    };
    if entry.uncompressed_size as u64 > PERSON_ASSET_MAX_BYTES {
        problems.push(format!(
            "{where_label} ({rel_path}): file is {} bytes, over the 64 MiB ({PERSON_ASSET_MAX_BYTES} bytes) per-file limit.",
            entry.uncompressed_size
        ));
        return None;
    }
    let remaining = budget.max_total_bytes.saturating_sub(budget.total_bytes);
    if entry.uncompressed_size as u64 > remaining {
        problems.push(format!(
            "{where_label} ({rel_path}): archive assets exceed the 2 GiB ({} bytes) total limit.",
            budget.max_total_bytes
        ));
        return None;
    }
    let read_limit = PERSON_ASSET_MAX_BYTES.min(remaining);
    let bytes = match archive.read_entry(rel_path, read_limit) {
        Ok(bytes) => bytes,
        Err(reason) => {
            problems.push(format!("{where_label} ({rel_path}): {reason}"));
            return None;
        }
    };
    let mime = match sniff_person_asset_bytes(&bytes, Some(expected_category)) {
        Ok(mime) => mime,
        Err(reason) => {
            problems.push(format!("{where_label} ({rel_path}): {reason}"));
            return None;
        }
    };
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let size = bytes.len();
    if !budget.blobs.contains_key(&sha256) {
        budget.total_bytes = budget.total_bytes.saturating_add(size as u64);
        budget.blobs.insert(sha256.clone(), bytes);
    }
    let asset_ref = json!({
        "sha256": sha256,
        "size": size,
        "type": mime.as_str(),
    });
    budget
        .by_path
        .insert(rel_path.to_owned(), (mime, asset_ref.clone()));
    Some(asset_ref)
}

fn service_for_image_override(name: &str) -> Option<&'static str> {
    registry().services.iter().find_map(|(service, prefix)| {
        (name.strip_prefix(prefix.as_str()) == Some("background-image")).then_some(service.as_str())
    })
}

fn is_theme_slug(text: &str) -> bool {
    let mut bytes = text.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_path_segment(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn slugify(text: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

fn is_safe_zip_rel_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path.contains("://")
        || path.starts_with("//")
    {
        return false;
    }
    path.split('/')
        .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn asset_ref_parts(value: &Value) -> Option<(&str, &str)> {
    let obj = value.as_object()?;
    let sha256 = obj.get("sha256")?.as_str()?;
    let mime = obj.get("type")?.as_str()?;
    person_doc::is_sha256(sha256).then_some((sha256, mime))
}

fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/avif" => "avif",
        "image/svg+xml" => "svg",
        "font/woff2" => "woff2",
        "font/woff" => "woff",
        "font/ttf" => "ttf",
        "font/otf" => "otf",
        _ => "bin",
    }
}

struct ZipEntryMeta {
    method: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    local_header_offset: u32,
}

struct ZipArchive<'a> {
    data: &'a [u8],
    entries: BTreeMap<String, ZipEntryMeta>,
}

impl<'a> ZipArchive<'a> {
    fn parse(data: &'a [u8]) -> Result<Self, String> {
        if data.len() < 22 {
            return Err("file is too short to be a ZIP archive".into());
        }
        let min_pos = data.len().saturating_sub(22 + 65_535);
        let mut eocd_pos = None;
        for pos in (min_pos..=data.len() - 22).rev() {
            if read_u32_le(data, pos) == Some(ZIP_EOCD_SIG) {
                let comment_len = read_u16_le(data, pos + 20).unwrap_or(0) as usize;
                if pos + 22 + comment_len == data.len() {
                    eocd_pos = Some(pos);
                    break;
                }
            }
        }
        let Some(eocd) = eocd_pos else {
            return Err("missing ZIP end-of-central-directory record".into());
        };
        let entry_count = read_u16_le(data, eocd + 10).ok_or("truncated EOCD")? as usize;
        let cd_size = read_u32_le(data, eocd + 12).ok_or("truncated EOCD")? as usize;
        let cd_offset = read_u32_le(data, eocd + 16).ok_or("truncated EOCD")? as usize;
        let cd_end = cd_offset
            .checked_add(cd_size)
            .filter(|&end| end <= eocd)
            .ok_or("ZIP central directory extends past end of file")?;

        let mut entries = BTreeMap::new();
        let mut cursor = cd_offset;
        for _ in 0..entry_count {
            if cursor + 46 > cd_end {
                return Err("truncated ZIP central directory header".into());
            }
            if read_u32_le(data, cursor) != Some(ZIP_CENTRAL_SIG) {
                return Err("corrupt ZIP central directory header".into());
            }
            let method = read_u16_le(data, cursor + 10).ok_or("truncated header")?;
            let crc32 = read_u32_le(data, cursor + 16).ok_or("truncated header")?;
            let compressed_size = read_u32_le(data, cursor + 20).ok_or("truncated header")?;
            let uncompressed_size = read_u32_le(data, cursor + 24).ok_or("truncated header")?;
            let name_len = read_u16_le(data, cursor + 28).ok_or("truncated header")? as usize;
            let extra_len = read_u16_le(data, cursor + 30).ok_or("truncated header")? as usize;
            let comment_len = read_u16_le(data, cursor + 32).ok_or("truncated header")? as usize;
            let local_header_offset = read_u32_le(data, cursor + 42).ok_or("truncated header")?;
            let name_start = cursor + 46;
            let name_end = name_start + name_len;
            let next = name_end + extra_len + comment_len;
            if next > cd_end {
                return Err("truncated ZIP entry name in central directory".into());
            }
            let name = std::str::from_utf8(&data[name_start..name_end])
                .map_err(|_| "ZIP entry filename is not valid UTF-8")?
                .to_owned();
            if !name.ends_with('/') {
                if !is_safe_zip_rel_path(&name) {
                    return Err(format!("unsafe ZIP entry path \"{name}\""));
                }
                entries.insert(
                    name,
                    ZipEntryMeta {
                        method,
                        crc32,
                        compressed_size,
                        uncompressed_size,
                        local_header_offset,
                    },
                );
            }
            cursor = next;
        }
        Ok(Self { data, entries })
    }

    fn entry(&self, name: &str) -> Option<&ZipEntryMeta> {
        self.entries.get(name)
    }

    fn read_entry(&self, name: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        let Some(meta) = self.entries.get(name) else {
            return Err(format!("missing \"{name}\" in archive"));
        };
        if meta.uncompressed_size as u64 > max_bytes {
            return Err(format!(
                "file is {} bytes, over the {} MiB ({max_bytes} bytes) per-file limit",
                meta.uncompressed_size,
                max_bytes / (1024 * 1024)
            ));
        }
        let local = meta.local_header_offset as usize;
        if local + 30 > self.data.len() || read_u32_le(self.data, local) != Some(ZIP_LOCAL_SIG) {
            return Err(format!("corrupt local header for \"{name}\""));
        }
        let local_name_len = read_u16_le(self.data, local + 26).unwrap_or(0) as usize;
        let local_extra_len = read_u16_le(self.data, local + 28).unwrap_or(0) as usize;
        let payload_start = local + 30 + local_name_len + local_extra_len;
        let payload_end = payload_start
            .checked_add(meta.compressed_size as usize)
            .filter(|&end| end <= self.data.len())
            .ok_or_else(|| format!("truncated payload for \"{name}\""))?;
        let compressed = &self.data[payload_start..payload_end];

        let out = match meta.method {
            0 => {
                if compressed.len() as u64 > max_bytes {
                    return Err(format!(
                        "file exceeds the {} MiB ({max_bytes} bytes) per-file limit",
                        max_bytes / (1024 * 1024)
                    ));
                }
                compressed.to_vec()
            }
            8 => {
                let mut decoder = DeflateDecoder::new(compressed).take(max_bytes + 1);
                let mut buf = Vec::new();
                decoder
                    .read_to_end(&mut buf)
                    .map_err(|error| format!("failed to decompress \"{name}\": {error}"))?;
                if buf.len() as u64 > max_bytes {
                    return Err(format!(
                        "decompressed file exceeds the {} MiB ({max_bytes} bytes) per-file limit",
                        max_bytes / (1024 * 1024)
                    ));
                }
                buf
            }
            other => {
                return Err(format!(
                    "unsupported ZIP compression method {other} for \"{name}\""
                ))
            }
        };

        if out.len() != meta.uncompressed_size as usize {
            return Err(format!(
                "size mismatch for \"{name}\" (declared {}, got {})",
                meta.uncompressed_size,
                out.len()
            ));
        }
        let mut crc = Crc::new();
        crc.update(&out);
        if crc.sum() != meta.crc32 {
            return Err(format!("CRC mismatch for \"{name}\""));
        }
        Ok(out)
    }
}

fn build_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut archive = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let mut crc = Crc::new();
        crc.update(data);
        let crc32 = crc.sum();
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(data).expect("deflate in memory");
        let compressed = encoder.finish().expect("deflate finish");
        let (method, payload) = if compressed.len() < data.len() {
            (8u16, compressed)
        } else {
            (0u16, data.clone())
        };
        let flags: u16 = 0x0800; // UTF-8 filename
        let local_offset = archive.len() as u32;
        let name_bytes = name.as_bytes();

        archive.extend_from_slice(&ZIP_LOCAL_SIG.to_le_bytes());
        archive.extend_from_slice(&20u16.to_le_bytes());
        archive.extend_from_slice(&flags.to_le_bytes());
        archive.extend_from_slice(&method.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&crc32.to_le_bytes());
        archive.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        archive.extend_from_slice(&(data.len() as u32).to_le_bytes());
        archive.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(name_bytes);
        archive.extend_from_slice(&payload);

        central.extend_from_slice(&ZIP_CENTRAL_SIG.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc32.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let central_offset = archive.len() as u32;
    let central_size = central.len() as u32;
    archive.extend_from_slice(&central);
    archive.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&central_size.to_le_bytes());
    archive.extend_from_slice(&central_offset.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive
}

fn read_u16_le(data: &[u8], at: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(at..at + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(data: &[u8], at: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_asset_budget_refuses_archive_before_decompressing_over_cap() {
        let png_a = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x01,
        ];
        let png_b = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x02,
        ];
        let png_c = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x03,
        ];
        let zip_bytes = build_zip(&[
            ("a.png".into(), png_a.clone()),
            ("b.png".into(), png_b.clone()),
            ("c.png".into(), png_c.clone()),
        ]);
        let archive = ZipArchive::parse(&zip_bytes).expect("valid zip");
        // Budget allows two 12-byte PNGs (24 bytes), not a third (36 bytes).
        let mut budget = AssetBudget::new(24);
        let mut problems = Vec::new();
        assert!(validate_zip_asset(
            &archive,
            "a.png",
            "image/*",
            "a",
            &mut budget,
            &mut problems
        )
        .is_some());
        assert!(validate_zip_asset(
            &archive,
            "b.png",
            "image/*",
            "b",
            &mut budget,
            &mut problems
        )
        .is_some());
        // Duplicate reference to a.png uses cached entry without consuming extra budget.
        assert!(validate_zip_asset(
            &archive,
            "a.png",
            "image/*",
            "a2",
            &mut budget,
            &mut problems
        )
        .is_some());
        assert!(validate_zip_asset(
            &archive,
            "c.png",
            "image/*",
            "c",
            &mut budget,
            &mut problems
        )
        .is_none());
        assert_eq!(budget.blobs.len(), 2);
        assert_eq!(budget.total_bytes, 24);
        assert!(
            problems.iter().any(|p| p.contains("total limit")),
            "expected incremental total-limit refusal, got {problems:?}"
        );
    }
}
