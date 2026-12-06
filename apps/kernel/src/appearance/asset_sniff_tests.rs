use super::{sniff_person_asset_bytes, PersonAssetMime};

fn valid_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
    ]
}

fn valid_jpeg() -> Vec<u8> {
    vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46]
}

fn valid_webp() -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&[0x24, 0x00, 0x00, 0x00]);
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(b"VP8 ");
    out
}

fn valid_avif_major() -> Vec<u8> {
    let mut out = vec![0x00, 0x00, 0x00, 0x14];
    out.extend_from_slice(b"ftypavif");
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    out.extend_from_slice(b"mif1");
    out
}

fn valid_avif_compat() -> Vec<u8> {
    let mut out = vec![0x00, 0x00, 0x00, 0x1c];
    out.extend_from_slice(b"ftypmif1");
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    out.extend_from_slice(b"miaf");
    out.extend_from_slice(b"avis");
    out.extend_from_slice(b"MA1B");
    out
}

fn valid_woff2() -> Vec<u8> {
    let mut out = b"wOF2".to_vec();
    out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
    out
}

fn valid_woff() -> Vec<u8> {
    let mut out = b"wOFF".to_vec();
    out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
    out
}

fn valid_ttf_sfnt() -> Vec<u8> {
    vec![0x00, 0x01, 0x00, 0x00, 0x00, 0x0f]
}

fn valid_ttf_true() -> Vec<u8> {
    let mut out = b"true".to_vec();
    out.extend_from_slice(&[0x00, 0x0f, 0x00, 0x80]);
    out
}

fn valid_otf() -> Vec<u8> {
    let mut out = b"OTTO".to_vec();
    out.extend_from_slice(&[0x00, 0x0c, 0x00, 0x80]);
    out
}

fn clean_svg() -> Vec<u8> {
    concat!(
        "\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<!-- theme icon -->\n",
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" viewBox=\"0 0 24 24\">\n",
        "  <defs><linearGradient id=\"g\"><stop offset=\"0%\" stop-color=\"#fff\"/></linearGradient><circle id=\"dot\" r=\"4\"/></defs>\n",
        "  <style>.badge { fill: url(#g); stroke: #111; }</style>\n",
        "  <rect class=\"badge\" width=\"24\" height=\"24\" title=\"switch on=1\"/>\n",
        "  <use href=\"#dot\"/>\n",
        "  <use xlink:href=\"#dot\"/>\n",
        "</svg>"
    )
    .as_bytes()
    .to_vec()
}

#[test]
fn sniffs_all_nine_valid_image_and_font_formats_from_magic_bytes() {
    let cases = [
        ("PNG", valid_png(), PersonAssetMime::ImagePng),
        ("JPEG", valid_jpeg(), PersonAssetMime::ImageJpeg),
        ("WebP", valid_webp(), PersonAssetMime::ImageWebp),
        (
            "AVIF (major brand)",
            valid_avif_major(),
            PersonAssetMime::ImageAvif,
        ),
        (
            "AVIF (compatible avis brand)",
            valid_avif_compat(),
            PersonAssetMime::ImageAvif,
        ),
        ("clean SVG", clean_svg(), PersonAssetMime::ImageSvgXml),
        ("WOFF2", valid_woff2(), PersonAssetMime::FontWoff2),
        ("WOFF", valid_woff(), PersonAssetMime::FontWoff),
        ("TTF (00010000)", valid_ttf_sfnt(), PersonAssetMime::FontTtf),
        ("TTF (true)", valid_ttf_true(), PersonAssetMime::FontTtf),
        ("OTF (OTTO)", valid_otf(), PersonAssetMime::FontOtf),
    ];
    for (label, data, expected) in cases {
        assert_eq!(
            sniff_person_asset_bytes(&data, None),
            Ok(expected),
            "{label} without declared type"
        );
        assert_eq!(
            sniff_person_asset_bytes(&data, Some(expected.as_str())),
            Ok(expected),
            "{label} with matching declared type"
        );
    }
}

#[test]
fn allows_compatible_mime_aliases_and_wildcards_returning_canonical_type() {
    assert_eq!(
        sniff_person_asset_bytes(&valid_woff(), Some("application/font-woff")),
        Ok(PersonAssetMime::FontWoff)
    );
    assert_eq!(
        sniff_person_asset_bytes(&valid_woff2(), Some("application/font-woff2")),
        Ok(PersonAssetMime::FontWoff2)
    );
    assert_eq!(
        sniff_person_asset_bytes(&valid_ttf_sfnt(), Some("application/x-font-ttf")),
        Ok(PersonAssetMime::FontTtf)
    );
    assert_eq!(
        sniff_person_asset_bytes(&valid_otf(), Some("application/x-font-opentype")),
        Ok(PersonAssetMime::FontOtf)
    );
    assert_eq!(
        sniff_person_asset_bytes(&valid_jpeg(), Some("image/jpg")),
        Ok(PersonAssetMime::ImageJpeg)
    );
    assert_eq!(
        sniff_person_asset_bytes(&clean_svg(), Some("image/svg+xml; charset=utf-8")),
        Ok(PersonAssetMime::ImageSvgXml)
    );
    assert_eq!(
        sniff_person_asset_bytes(&valid_png(), Some("image/*")),
        Ok(PersonAssetMime::ImagePng)
    );
    assert_eq!(
        sniff_person_asset_bytes(&valid_woff2(), Some("font/*")),
        Ok(PersonAssetMime::FontWoff2)
    );
    assert_eq!(
        sniff_person_asset_bytes(&valid_png(), Some("")),
        Ok(PersonAssetMime::ImagePng)
    );
}

#[test]
fn refuses_declared_type_mismatches_with_clear_reasons() {
    let cases = [
        ("JPEG as PNG", valid_jpeg(), "image/png", "image/jpeg"),
        ("WOFF2 as PNG", valid_woff2(), "image/png", "font/woff2"),
        ("WOFF2 as image/*", valid_woff2(), "image/*", "font/woff2"),
        ("PNG as font/*", valid_png(), "font/*", "image/png"),
        ("WOFF as WOFF2", valid_woff(), "font/woff2", "font/woff"),
        ("PNG as text/plain", valid_png(), "text/plain", "image/png"),
    ];
    for (label, data, declared, actual) in cases {
        let err = sniff_person_asset_bytes(&data, Some(declared)).unwrap_err();
        assert!(
            err.contains(actual) && err.contains(declared),
            "{label}: {err}"
        );
    }
}

#[test]
fn refuses_disguised_binaries_archives_html_and_non_assets() {
    let exe = vec![0x4d, 0x5a, 0x90, 0x00, 0x03, 0x00, 0x00, 0x00];
    let elf = vec![0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01, 0x01, 0x00];
    let mut zip = b"PK\x03\x04".to_vec();
    zip.extend_from_slice(&[0x14, 0x00, 0x00, 0x00]);
    let html = b"<!DOCTYPE html><html><body><p>hi</p></body></html>".to_vec();
    let mut mp4 = vec![0x00, 0x00, 0x00, 0x14];
    mp4.extend_from_slice(b"ftypmp42");
    mp4.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    mp4.extend_from_slice(b"isom");
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&[0x24, 0x00, 0x00, 0x00]);
    wav.extend_from_slice(b"WAVE");

    let cases: [(&str, Vec<u8>, Option<&str>, &str); 8] = [
        (
            "renamed .exe as PNG",
            exe,
            Some("image/png"),
            "Windows executable",
        ),
        ("ELF as WOFF2", elf, Some("font/woff2"), "ELF binary"),
        ("ZIP archive", zip, Some("image/png"), "ZIP archive"),
        ("HTML as SVG", html, Some("image/svg+xml"), "HTML document"),
        (
            "plain text",
            b"hello world".to_vec(),
            Some("text/plain"),
            "not a supported image or font",
        ),
        (
            "MP4 as AVIF",
            mp4,
            Some("image/avif"),
            "ISO media container",
        ),
        (
            "WAV as WebP",
            wav,
            Some("image/webp"),
            "not a supported image or font",
        ),
        (
            "random bytes",
            vec![0xde, 0xad, 0xbe, 0xef, 0x01, 0x02, 0x03, 0x04],
            None,
            "not a supported image or font",
        ),
    ];
    for (label, data, declared, expected_substr) in cases {
        let err = sniff_person_asset_bytes(&data, declared).unwrap_err();
        assert!(err.contains(expected_substr), "{label}: {err}");
        if let Some(decl) = declared {
            assert!(err.contains(decl), "{label} missing declared type: {err}");
        }
    }
}

#[test]
fn refuses_empty_and_truncated_headers() {
    let mut trunc_webp = b"RIFF".to_vec();
    trunc_webp.extend_from_slice(&[0, 0, 0, 0]);
    trunc_webp.extend_from_slice(b"WEB");
    let mut trunc_avif = vec![0, 0, 0, 12];
    trunc_avif.extend_from_slice(b"ftypavi");
    let mut bad_avif = vec![0, 0, 0, 8];
    bad_avif.extend_from_slice(b"ftypavif");

    let cases: [(&str, Vec<u8>); 8] = [
        ("empty", vec![]),
        ("truncated PNG", vec![0x89, 0x50, 0x4e, 0x47]),
        ("truncated JPEG", vec![0xff, 0xd8]),
        ("truncated WebP", trunc_webp),
        ("truncated AVIF", trunc_avif),
        ("corrupt AVIF box size", bad_avif),
        ("truncated WOFF2", b"wOF".to_vec()),
        ("truncated SVG tag", b"<svg".to_vec()),
    ];
    for (label, data) in cases {
        let err = sniff_person_asset_bytes(&data, None).unwrap_err();
        assert!(!err.is_empty(), "{label} must give a reason");
    }
    assert_eq!(
        sniff_person_asset_bytes(&[], None).unwrap_err(),
        "The file is empty."
    );
}

#[test]
fn refuses_unsafe_svgs_with_clear_reasons() {
    let cases = [
        (
            "<script> element",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#,
            "script",
        ),
        (
            "uppercase <SCRIPT>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><SCRIPT>alert(1)</SCRIPT></svg>"#,
            "script",
        ),
        (
            "namespaced <svg:script>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><svg:script>alert(1)</svg:script></svg>"#,
            "script",
        ),
        (
            "onload attribute",
            r#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"></svg>"#,
            "event handler",
        ),
        (
            "slash-separated onload",
            r#"<svg/onload=alert(1)>"#,
            "event handler",
        ),
        (
            "uppercase ONCLICK",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect ONCLICK="alert(1)"/></svg>"#,
            "event handler",
        ),
        (
            "javascript: URI",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><a href="javascript:alert(1)"><rect/></a></svg>"#,
            "URI",
        ),
        (
            "entity-obfuscated javascript: URI",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><a href="&#106;avascript:alert(1)"><rect/></a></svg>"#,
            "URI",
        ),
        (
            "tab-entity obfuscated javascript: URI",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><a xlink:href="java&#x09;script:alert(1)"><rect/></a></svg>"#,
            "URI",
        ),
        (
            "vbscript: URI",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><a href="vbscript:msgbox(1)"><rect/></a></svg>"#,
            "URI",
        ),
        (
            "data:text/html URI",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><a href="data:text/html,<script>alert(1)</script>"><rect/></a></svg>"#,
            "HTML URI",
        ),
        (
            "<foreignObject>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><div>hi</div></foreignObject></svg>"#,
            "foreignObject",
        ),
        (
            "<iframe>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><iframe src="https://example.com"/></svg>"#,
            "iframe",
        ),
        (
            "<embed>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><embed src="x.swf"/></svg>"#,
            "embed",
        ),
        (
            "<object>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><object data="x.pdf"/></svg>"#,
            "object",
        ),
        (
            "<!ENTITY DTD",
            r#"<?xml version="1.0"?><!DOCTYPE svg [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><svg>&xxe;</svg>"#,
            "ENTITY",
        ),
        (
            "external DTD SYSTEM",
            r#"<!DOCTYPE svg SYSTEM "https://evil.example/a.dtd"><svg xmlns="http://www.w3.org/2000/svg"/>"#,
            "DTD",
        ),
        (
            "external DTD PUBLIC",
            r#"<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd"><svg/>"#,
            "DTD",
        ),
        (
            "<?xml-stylesheet PI",
            r#"<?xml-stylesheet type="text/xsl" href="https://evil.example/x.xsl"?><svg xmlns="http://www.w3.org/2000/svg"/>"#,
            "xml-stylesheet",
        ),
        (
            "external <use href=https://>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><use href="https://evil.example/sprite.svg#a"/></svg>"#,
            "external URL",
        ),
        (
            "external <use xlink:href=http://>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><use xlink:href="http://evil.example/sprite.svg#a"/></svg>"#,
            "external URL",
        ),
        (
            "protocol-relative <use href=//>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><use href="//evil.example/sprite.svg#a"/></svg>"#,
            "external URL",
        ),
        (
            "entity-obfuscated external href",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><use href="&#x68;ttps://evil.example/sprite.svg#a"/></svg>"#,
            "external URL",
        ),
        (
            "<style> @import",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><style>@import url("https://evil.example/a.css");</style></svg>"#,
            "@import",
        ),
        (
            "<style> external url()",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><style>.a{background:url(https://evil.example/a.png)}</style></svg>"#,
            "external URL",
        ),
        (
            "CSS hex-escaped external url()",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:url(\68 ttps://evil.example/a.png)"/></svg>"#,
            "external URL",
        ),
        (
            "CSS expression()",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="width:expression(alert(1))"/></svg>"#,
            "active CSS",
        ),
        (
            "<set> animating href",
            r##"<svg xmlns="http://www.w3.org/2000/svg"><set attributeName="href" to="#x"/></svg>"##,
            "animation",
        ),
        (
            "CDATA comment delimiters wrapping <script>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><desc><![CDATA[<!--]]></desc><script>alert(1)</script><desc><![CDATA[-->]]></desc></svg>"#,
            "script",
        ),
        (
            "CDATA </style> breakout hiding @import",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><style><![CDATA[.x{content:"</style>"} @import url("https://evil.example/a.css");]]></style></svg>"#,
            "@import",
        ),
        (
            "nested element inside <style>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><style><script>alert(1)</script></style></svg>"#,
            "nested",
        ),
        (
            "unclosed <style> element",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><style>.a{fill:red}"#,
            "unclosed",
        ),
        (
            "presentation attribute external url()",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="url(https://evil.example/g.svg#a)"/></svg>"#,
            "external URL",
        ),
        (
            "data:image/svg+xml URI",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="data:image/svg+xml,<svg/>"/></svg>"#,
            "HTML URI",
        ),
    ];
    for (label, svg, expected) in cases {
        let err = sniff_person_asset_bytes(svg.as_bytes(), Some("image/svg+xml")).unwrap_err();
        assert!(
            err.to_lowercase().contains(&expected.to_lowercase()),
            "{label}: expected {expected:?} in {err:?}"
        );
    }
}

#[test]
fn allows_clean_svg_with_literal_comment_tokens_in_cdata_and_does_not_panic_on_multibyte_utf8() {
    let cdata_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><desc><![CDATA[<!-- not a comment]]></desc><rect width="4" height="4"/></svg>"#;
    assert_eq!(
        sniff_person_asset_bytes(cdata_svg, Some("image/svg+xml")),
        Ok(PersonAssetMime::ImageSvgXml)
    );

    // Byte 14 lands inside the 2-byte UTF-8 sequence for 'é' (13 ASCII bytes + 0xc3 0xa9).
    let non_ascii = "<aaaaaaaaaaaaé".as_bytes();
    assert!(sniff_person_asset_bytes(non_ascii, Some("image/*")).is_err());
}
