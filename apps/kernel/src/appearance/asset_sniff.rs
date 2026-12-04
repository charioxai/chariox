//! Magic-byte content-type sniffing and strict SVG safety validation for person assets.
//! Mirrors Cloud's `packages/terminal-domain/src/person-doc/person-asset-sniff.ts`.

use regex::Regex;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PersonAssetMime {
    ImagePng,
    ImageJpeg,
    ImageWebp,
    ImageAvif,
    ImageSvgXml,
    FontWoff2,
    FontWoff,
    FontTtf,
    FontOtf,
}

impl PersonAssetMime {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ImagePng => "image/png",
            Self::ImageJpeg => "image/jpeg",
            Self::ImageWebp => "image/webp",
            Self::ImageAvif => "image/avif",
            Self::ImageSvgXml => "image/svg+xml",
            Self::FontWoff2 => "font/woff2",
            Self::FontWoff => "font/woff",
            Self::FontTtf => "font/ttf",
            Self::FontOtf => "font/otf",
        }
    }

    pub(crate) fn is_image(self) -> bool {
        matches!(
            self,
            Self::ImagePng
                | Self::ImageJpeg
                | Self::ImageWebp
                | Self::ImageAvif
                | Self::ImageSvgXml
        )
    }

    pub(crate) fn is_font(self) -> bool {
        matches!(
            self,
            Self::FontWoff2 | Self::FontWoff | Self::FontTtf | Self::FontOtf
        )
    }

    fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::ImagePng => &[],
            Self::ImageJpeg => &["image/jpg", "image/pjpeg"],
            Self::ImageWebp => &[],
            Self::ImageAvif => &[],
            Self::ImageSvgXml => &[],
            Self::FontWoff2 => &["application/font-woff2", "application/x-font-woff2"],
            Self::FontWoff => &["application/font-woff", "application/x-font-woff"],
            Self::FontTtf => &[
                "application/x-font-ttf",
                "application/x-font-truetype",
                "application/font-sfnt",
                "font/sfnt",
                "font/truetype",
            ],
            Self::FontOtf => &[
                "application/x-font-opentype",
                "application/vnd.ms-opentype",
                "application/font-sfnt",
                "font/sfnt",
                "font/opentype",
            ],
        }
    }
}

struct SniffPatterns {
    entity_decl: Regex,
    xml_stylesheet: Regex,
    doctype_external: Regex,
    doctype_scheme: Regex,
    xml_entity: Regex,
    css_comment: Regex,
    css_hex_escape: Regex,
    css_char_escape: Regex,
    css_import: Regex,
    css_active: Regex,
    css_url: Regex,
    danger_script: Regex,
    danger_data_html: Regex,
    external_url: Regex,
    xml_comment: Regex,
    cdata_strip: Regex,
}

fn patterns() -> &'static SniffPatterns {
    static PATTERNS: OnceLock<SniffPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let compile = |pattern: &str| Regex::new(pattern).expect("asset sniff regex");
        SniffPatterns {
            entity_decl: compile(r"(?i)<!entity\b"),
            xml_stylesheet: compile(r"(?i)<\?xml-stylesheet\b"),
            doctype_external: compile(r"(?i)\b(?:system|public)\b"),
            doctype_scheme: compile(r"(?i)(?:https?://|file://|//)"),
            xml_entity: compile(r"(?i)&(?:#x([0-9a-f]+)|#([0-9]+)|([a-z]+));?"),
            css_comment: compile(r"(?s)/\*.*?\*/"),
            css_hex_escape: compile(r"(?i)\\([0-9a-f]{1,6})\s?"),
            css_char_escape: compile(r"\\(.)"),
            css_import: compile(r"(?i)@import\b"),
            css_active: compile(r"(?i)expression\s*\(|-moz-binding\s*:"),
            css_url: compile(r"(?i)url\s*\(([^)]*)\)"),
            danger_script: compile(r#"(?i)(?:^|[\s("';,])(?:javascript|vbscript)\s*:"#),
            danger_data_html: compile(
                r#"(?i)(?:^|[\s("';,])data\s*:\s*(?:text\s*/\s*html|application\s*/\s*xhtml\+xml|text\s*/\s*javascript|application\s*/\s*javascript)\b"#,
            ),
            external_url: compile(r"(?i)^(?:https?://|//)"),
            xml_comment: compile(r"(?s)<!--.*?-->"),
            cdata_strip: compile(r"(?s)<!\[CDATA\[(.*?)\]\]>"),
        }
    })
}

fn is_avif(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if box_size != 0 && box_size < 12 {
        return false;
    }
    if &bytes[8..12] == b"avif" || &bytes[8..12] == b"avis" {
        return true;
    }
    let end = (if box_size == 0 { bytes.len() } else { box_size })
        .min(bytes.len())
        .min(4096);
    let mut at = 16;
    while at + 4 <= end {
        if &bytes[at..at + 4] == b"avif" || &bytes[at..at + 4] == b"avis" {
            return true;
        }
        at += 4;
    }
    false
}

fn sniff_binary_asset(bytes: &[u8]) -> Option<PersonAssetMime> {
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some(PersonAssetMime::ImagePng);
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(PersonAssetMime::ImageJpeg);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(PersonAssetMime::ImageWebp);
    }
    if is_avif(bytes) {
        return Some(PersonAssetMime::ImageAvif);
    }
    if bytes.starts_with(b"wOF2") {
        return Some(PersonAssetMime::FontWoff2);
    }
    if bytes.starts_with(b"wOFF") {
        return Some(PersonAssetMime::FontWoff);
    }
    if bytes.starts_with(&[0x00, 0x01, 0x00, 0x00]) || bytes.starts_with(b"true") {
        return Some(PersonAssetMime::FontTtf);
    }
    if bytes.starts_with(b"OTTO") {
        return Some(PersonAssetMime::FontOtf);
    }
    None
}

fn describe_rejected_binary(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"MZ") {
        return Some("a Windows executable");
    }
    if bytes.starts_with(&[0x7f, 0x45, 0x4c, 0x46]) {
        return Some("an ELF binary");
    }
    if bytes.starts_with(&[0xfe, 0xed, 0xfa, 0xce])
        || bytes.starts_with(&[0xfe, 0xed, 0xfa, 0xcf])
        || bytes.starts_with(&[0xce, 0xfa, 0xed, 0xfe])
        || bytes.starts_with(&[0xcf, 0xfa, 0xed, 0xfe])
        || bytes.starts_with(&[0xca, 0xfe, 0xba, 0xbe])
    {
        return Some("a Mach-O or Java binary");
    }
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        return Some("a ZIP archive");
    }
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return Some("a gzip archive");
    }
    if bytes.starts_with(b"%PDF-") {
        return Some("a PDF document");
    }
    if bytes.starts_with(&[0x00, 0x61, 0x73, 0x6d]) {
        return Some("a WebAssembly binary");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("a GIF image");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some("an ISO media container");
    }
    None
}

fn normalize_declared_type(declared_type: Option<&str>) -> String {
    let Some(declared) = declared_type else {
        return String::new();
    };
    declared
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn declared_matches_sniffed(declared: &str, sniffed: PersonAssetMime) -> bool {
    if declared.is_empty() || declared == sniffed.as_str() {
        return true;
    }
    if declared == "image/*" && sniffed.is_image() {
        return true;
    }
    if declared == "font/*" && sniffed.is_font() {
        return true;
    }
    sniffed.aliases().contains(&declared)
}

fn skip_whitespace(bytes: &[u8], mut at: usize) -> usize {
    while at < bytes.len() && matches!(bytes[at], b' ' | b'\t' | b'\n' | b'\r') {
        at += 1;
    }
    at
}

/// Advances past a `<!DOCTYPE ...>` declaration including any `[...]` internal subset.
fn end_of_doctype(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = start + 9;
    let mut bracket_depth = 0usize;
    let mut quote = 0u8;
    while at < bytes.len() {
        let byte = bytes[at];
        if quote != 0 {
            if byte == quote {
                quote = 0;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = byte;
        } else if byte == b'[' {
            bracket_depth += 1;
        } else if byte == b']' {
            bracket_depth = bracket_depth.saturating_sub(1);
        } else if byte == b'>' && bracket_depth == 0 {
            return Some(at + 1);
        }
        at += 1;
    }
    None
}

fn starts_with_ignore_ascii_case(text: &str, at: usize, needle: &str) -> bool {
    text.get(at..at + needle.len())
        .is_some_and(|slice| slice.eq_ignore_ascii_case(needle))
}

fn root_element_offset(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = skip_whitespace(bytes, 0);
    while at < bytes.len() {
        if text[at..].starts_with("<?") {
            let end = text[at + 2..].find("?>")?;
            at = skip_whitespace(bytes, at + 2 + end + 2);
        } else if text[at..].starts_with("<!--") {
            let end = text[at + 4..].find("-->")?;
            at = skip_whitespace(bytes, at + 4 + end + 3);
        } else if starts_with_ignore_ascii_case(text, at, "<!doctype") {
            let end = end_of_doctype(text, at)?;
            at = skip_whitespace(bytes, end);
        } else {
            return Some(at);
        }
    }
    None
}

fn is_svg_root(text: &str, root_at: Option<usize>) -> bool {
    let Some(at) = root_at else {
        return false;
    };
    if !starts_with_ignore_ascii_case(text, at, "<svg") {
        return false;
    }
    matches!(
        text.as_bytes().get(at + 4),
        Some(b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r')
    )
}

fn looks_like_html(text: &str, root_at: Option<usize>) -> bool {
    let trimmed = text.trim_start();
    if trimmed.len() >= 14 && trimmed[..14].eq_ignore_ascii_case("<!doctype html") {
        return true;
    }
    let Some(at) = root_at else {
        return false;
    };
    for tag in ["<html", "<head", "<body", "<script"] {
        if starts_with_ignore_ascii_case(text, at, tag)
            && matches!(
                text.as_bytes().get(at + tag.len()),
                Some(b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r')
            )
        {
            return true;
        }
    }
    false
}

fn decode_xml_entities_once(text: &str) -> String {
    patterns()
        .xml_entity
        .replace_all(text, |caps: &regex::Captures<'_>| {
            if let Some(hex) = caps.get(1) {
                return u32::from_str_radix(hex.as_str(), 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map_or_else(String::new, |ch| ch.to_string());
            }
            if let Some(dec) = caps.get(2) {
                return dec
                    .as_str()
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map_or_else(String::new, |ch| ch.to_string());
            }
            if let Some(named) = caps.get(3) {
                let resolved = match named.as_str().to_ascii_lowercase().as_str() {
                    "amp" => Some("&"),
                    "lt" => Some("<"),
                    "gt" => Some(">"),
                    "quot" => Some("\""),
                    "apos" => Some("'"),
                    "colon" => Some(":"),
                    "tab" => Some("\t"),
                    "newline" => Some("\n"),
                    _ => None,
                };
                if let Some(value) = resolved {
                    return value.to_owned();
                }
            }
            caps[0].to_owned()
        })
        .into_owned()
}

fn decode_xml_entities(text: &str) -> String {
    let first = decode_xml_entities_once(text);
    if first.contains('&') {
        decode_xml_entities_once(&first)
    } else {
        first
    }
}

fn decode_css_escapes(css: &str) -> String {
    let patterns = patterns();
    let no_comments = patterns.css_comment.replace_all(css, "");
    let hex_decoded =
        patterns
            .css_hex_escape
            .replace_all(&no_comments, |caps: &regex::Captures<'_>| {
                u32::from_str_radix(&caps[1], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map_or_else(String::new, |ch| ch.to_string())
            });
    patterns
        .css_char_escape
        .replace_all(&hex_decoded, "$1")
        .into_owned()
}

fn strip_controls(text: &str) -> String {
    text.chars().filter(|ch| (*ch as u32) >= 0x20).collect()
}

fn has_dangerous_scheme(value: &str) -> bool {
    let cleaned = strip_controls(value);
    let patterns = patterns();
    patterns.danger_script.is_match(&cleaned) || patterns.danger_data_html.is_match(&cleaned)
}

fn is_external_url(value: &str) -> bool {
    let cleaned = strip_controls(value);
    patterns().external_url.is_match(cleaned.trim())
}

fn check_css_safety(raw_css: &str) -> Option<String> {
    let patterns = patterns();
    let css = decode_css_escapes(raw_css);
    if patterns.css_import.is_match(&css) {
        return Some("SVG stylesheet contains an unsafe @import rule.".into());
    }
    if patterns.css_active.is_match(&css) {
        return Some("SVG stylesheet contains unsafe active CSS.".into());
    }
    for caps in patterns.css_url.captures_iter(&css) {
        let raw_target = caps.get(1).map_or("", |m| m.as_str()).trim();
        let unquoted = raw_target.strip_prefix(['"', '\'']).unwrap_or(raw_target);
        let unquoted = unquoted.strip_suffix(['"', '\'']).unwrap_or(unquoted);
        let target = strip_controls(unquoted);
        let target = target.trim();
        if target.is_empty() || target.starts_with('#') {
            continue;
        }
        if has_dangerous_scheme(target) {
            return Some("SVG stylesheet contains an unsafe script or HTML URI.".into());
        }
        if is_external_url(target) {
            return Some("SVG stylesheet references an external URL.".into());
        }
    }
    None
}

fn is_forbidden_svg_element(local_tag: &str) -> bool {
    matches!(
        local_tag,
        "script"
            | "foreignobject"
            | "iframe"
            | "embed"
            | "object"
            | "applet"
            | "handler"
            | "listener"
            | "base"
            | "meta"
            | "link"
    )
}

fn is_event_handler_attr(name: &str) -> bool {
    name.starts_with("on") && name.len() > 2 && name[2..].bytes().all(|b| b.is_ascii_lowercase())
}

fn check_tag_attributes(tag_name: &str, body: &str) -> Option<String> {
    let bytes = body.as_bytes();
    let mut at = 0usize;
    while at < bytes.len() {
        while at < bytes.len() && (bytes[at].is_ascii_whitespace() || bytes[at] == b'/') {
            at += 1;
        }
        if at >= bytes.len() {
            break;
        }
        let name_start = at;
        while at < bytes.len()
            && !bytes[at].is_ascii_whitespace()
            && !matches!(bytes[at], b'=' | b'/' | b'>')
        {
            at += 1;
        }
        let raw_name = &body[name_start..at];
        if raw_name.is_empty() {
            at += 1;
            continue;
        }
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let mut raw_value = "";
        if at < bytes.len() && bytes[at] == b'=' {
            at += 1;
            while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            if at < bytes.len() && (bytes[at] == b'"' || bytes[at] == b'\'') {
                let quote = bytes[at] as char;
                at += 1;
                let value_start = at;
                let Some(rel_end) = body[at..].find(quote) else {
                    return Some("SVG contains an unclosed attribute value.".into());
                };
                raw_value = &body[value_start..at + rel_end];
                at = at + rel_end + 1;
            } else {
                let value_start = at;
                while at < bytes.len()
                    && !bytes[at].is_ascii_whitespace()
                    && !matches!(bytes[at], b'/' | b'>')
                {
                    at += 1;
                }
                raw_value = &body[value_start..at];
            }
        }

        let attr_lower = raw_name.to_ascii_lowercase();
        let attr_local = attr_lower
            .find(':')
            .map_or(attr_lower.as_str(), |colon| &attr_lower[colon + 1..]);
        if is_event_handler_attr(&attr_lower) || is_event_handler_attr(attr_local) {
            return Some(format!(
                "SVG contains unsafe event handler attribute ({raw_name})."
            ));
        }

        let decoded = decode_xml_entities(raw_value);
        if has_dangerous_scheme(&decoded) {
            return Some(format!(
                "SVG contains unsafe active script or HTML URI in {raw_name}."
            ));
        }

        if attr_local == "attributename" {
            let target = strip_controls(&decoded).trim().to_ascii_lowercase();
            let target_local = target
                .find(':')
                .map_or(target.as_str(), |colon| &target[colon + 1..]);
            if target_local == "href" || is_event_handler_attr(target_local) {
                return Some(format!(
                    "SVG animation targets an unsafe attribute ({}).",
                    decoded.trim()
                ));
            }
        }

        let is_xmlns = attr_lower == "xmlns" || attr_lower.starts_with("xmlns:");
        if !is_xmlns
            && (attr_local == "href"
                || matches!(
                    attr_lower.as_str(),
                    "href" | "src" | "action" | "formaction" | "data"
                ))
            && is_external_url(&decoded)
        {
            return Some(format!(
                "SVG <{tag_name}> references an external URL in {raw_name}."
            ));
        }

        if attr_lower == "style" {
            if let Some(css_error) = check_css_safety(&decoded) {
                return Some(css_error);
            }
        }
    }
    None
}

/// Finds the closing `>` of a tag starting at `start` (`<`), respecting quoted attribute values.
fn end_of_tag(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut quote = 0u8;
    for (offset, &byte) in bytes[start + 1..].iter().enumerate() {
        if quote != 0 {
            if byte == quote {
                quote = 0;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = byte;
        } else if byte == b'>' {
            return Some(start + 1 + offset);
        }
    }
    None
}

fn check_doctype_declarations(svg: &str) -> Option<String> {
    let patterns = patterns();
    let lower = svg.to_ascii_lowercase();
    let mut at = 0usize;
    while at < svg.len() {
        let Some(rel) = lower[at..].find("<!doctype") else {
            return None;
        };
        let found = at + rel;
        let Some(end) = end_of_doctype(svg, found) else {
            return Some("SVG contains an unclosed DOCTYPE declaration.".into());
        };
        let decl = &svg[found..end];
        if patterns.doctype_external.is_match(decl)
            || decl.contains('[')
            || patterns.doctype_scheme.is_match(decl)
        {
            return Some("SVG contains an external or inline DTD declaration.".into());
        }
        at = end;
    }
    None
}

fn find_closing_style_tag(rest: &str, raw_tag_name: &str) -> Option<(usize, usize)> {
    let prefix = format!("</{}", raw_tag_name.to_ascii_lowercase());
    let lower = rest.to_ascii_lowercase();
    let mut search = 0usize;
    while let Some(rel) = lower[search..].find(&prefix) {
        let start = search + rel;
        let mut cursor = start + prefix.len();
        let bytes = rest.as_bytes();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'>' {
            return Some((start, cursor + 1));
        }
        search = start + 2;
    }
    None
}

fn svg_safety_failure(svg: &str) -> Option<String> {
    let patterns = patterns();
    if patterns.entity_decl.is_match(svg) {
        return Some("SVG contains an unsafe <!ENTITY declaration.".into());
    }
    if let Some(doctype_failure) = check_doctype_declarations(svg) {
        return Some(doctype_failure);
    }
    if patterns.xml_stylesheet.is_match(svg) {
        return Some("SVG contains an unsafe <?xml-stylesheet processing instruction.".into());
    }

    let without_comments = patterns.xml_comment.replace_all(svg, "");
    if without_comments.contains("<!--") {
        return Some("SVG contains an unclosed comment.".into());
    }

    let mut at = 0usize;
    while at < without_comments.len() {
        let Some(rel_open) = without_comments[at..].find('<') else {
            break;
        };
        let open = at + rel_open;
        if without_comments[open..].starts_with("<![CDATA[") {
            let Some(rel_end) = without_comments[open + 9..].find("]]>") else {
                return Some("SVG contains an unclosed CDATA section.".into());
            };
            at = open + 9 + rel_end + 3;
            continue;
        }
        if without_comments[open..].starts_with("<?") {
            let Some(rel_end) = without_comments[open + 2..].find("?>") else {
                return Some("SVG contains an unclosed processing instruction.".into());
            };
            at = open + 2 + rel_end + 2;
            continue;
        }
        if starts_with_ignore_ascii_case(&without_comments, open, "<!doctype") {
            let Some(doc_end) = end_of_doctype(&without_comments, open) else {
                return Some("SVG contains an unclosed DOCTYPE declaration.".into());
            };
            at = doc_end;
            continue;
        }
        if without_comments[open..].starts_with("</") {
            let Some(rel_end) = without_comments[open + 2..].find('>') else {
                break;
            };
            at = open + 2 + rel_end + 1;
            continue;
        }
        if without_comments[open..].starts_with("<!") {
            return Some("SVG contains an unsafe XML declaration.".into());
        }

        let Some(close) = end_of_tag(&without_comments, open) else {
            return Some("SVG contains an unclosed element tag.".into());
        };
        let inside = &without_comments[open + 1..close];
        let name_end = inside
            .bytes()
            .position(|b| b.is_ascii_whitespace() || b == b'/' || b == b'>')
            .unwrap_or(inside.len());
        let raw_tag_name = &inside[..name_end];
        if raw_tag_name.is_empty() {
            at = close + 1;
            continue;
        }
        let lower_tag = raw_tag_name.to_ascii_lowercase();
        let local_tag = lower_tag
            .find(':')
            .map_or(lower_tag.as_str(), |colon| &lower_tag[colon + 1..]);

        if is_forbidden_svg_element(local_tag) {
            return Some(if local_tag == "script" {
                "SVG contains active <script> content.".into()
            } else {
                format!("SVG contains unsafe <{raw_tag_name}> element.")
            });
        }

        let self_closing = inside.trim_end().ends_with('/');
        let body_end = if self_closing {
            inside.rfind('/').unwrap_or(inside.len())
        } else {
            inside.len()
        };
        let attr_body = &inside[raw_tag_name.len()..body_end];
        if let Some(attr_failure) = check_tag_attributes(raw_tag_name, attr_body) {
            return Some(attr_failure);
        }

        if local_tag == "style" && !self_closing {
            let rest = &without_comments[close + 1..];
            let (style_raw, next_at) = match find_closing_style_tag(rest, raw_tag_name) {
                Some((start, end)) => (&rest[..start], close + 1 + end),
                None => (rest, without_comments.len()),
            };
            let style_text = patterns.cdata_strip.replace_all(style_raw, "$1");
            if let Some(css_error) = check_css_safety(&decode_xml_entities(&style_text)) {
                return Some(css_error);
            }
            at = next_at;
            continue;
        }

        at = close + 1;
    }
    None
}

enum MarkupSniff {
    Svg(Option<String>),
    Html,
}

fn sniff_svg_or_html(bytes: &[u8]) -> Option<MarkupSniff> {
    if bytes.contains(&0) {
        return None;
    }
    let without_bom = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let first = skip_whitespace(without_bom, 0);
    if first < without_bom.len() && without_bom[first] != b'<' {
        return None;
    }
    let text = std::str::from_utf8(without_bom).ok()?;
    let root_at = root_element_offset(text);
    if is_svg_root(text, root_at) {
        return Some(MarkupSniff::Svg(svg_safety_failure(text)));
    }
    if looks_like_html(text, root_at) {
        return Some(MarkupSniff::Html);
    }
    None
}

/// Validates person-asset bytes by magic bytes (and strict SVG safety rules) instead of trusting a
/// filename or declared MIME type. Returns the canonical sniffed MIME type when valid, or a
/// user-facing refusal reason otherwise.
pub(crate) fn sniff_person_asset_bytes(
    bytes: &[u8],
    declared_type: Option<&str>,
) -> Result<PersonAssetMime, String> {
    if bytes.is_empty() {
        return Err("The file is empty.".into());
    }

    let declared = normalize_declared_type(declared_type);
    let mut sniffed = sniff_binary_asset(bytes);
    let mut found_label: Option<&'static str> = None;

    if sniffed.is_none() {
        found_label = describe_rejected_binary(bytes);
        if found_label.is_none() {
            match sniff_svg_or_html(bytes) {
                Some(MarkupSniff::Svg(Some(error))) => return Err(error),
                Some(MarkupSniff::Svg(None)) => sniffed = Some(PersonAssetMime::ImageSvgXml),
                Some(MarkupSniff::Html) => found_label = Some("an HTML document"),
                None => {}
            }
        }
    }

    let Some(sniffed) = sniffed else {
        if let Some(label) = found_label {
            return Err(if declared.is_empty() {
                format!("File is {label}, not a supported image or font.")
            } else {
                format!("File is {label}, not {declared}.")
            });
        }
        return Err(if declared.is_empty() {
            "File bytes are not a supported image or font.".into()
        } else {
            format!("File bytes are not a supported image or font (declared as {declared}).")
        });
    };

    if !declared_matches_sniffed(&declared, sniffed) {
        return Err(format!(
            "File contents are {}, not {declared}.",
            sniffed.as_str()
        ));
    }

    Ok(sniffed)
}

#[cfg(test)]
#[path = "asset_sniff_tests.rs"]
mod tests;
