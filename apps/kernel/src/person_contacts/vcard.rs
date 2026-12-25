//! vCard 3.0 (RFC 2426), the form evolution-data-server keeps a contact in: the fields Chariox
//! reads and writes, and every other line of a card carried through exactly as it came, so a
//! change from here never costs the person a photo, an address or what another app added.
//! Also reads and normalizes vCard 2.1, 3.0 and 4.0 cards for import.
use crate::local::{ContactEmail, ContactEmailLabel, ContactPhone, ContactPhoneLabel};
use base64::alphabet::STANDARD as BASE64_STANDARD_ALPHABET;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// The largest photo a card is read or written with.
pub(crate) const MAX_PHOTO_BYTES: usize = 2 * 1024 * 1024;
/// `MAX_PHOTO_BYTES` as base64, padding included.
const MAX_PHOTO_B64_CHARS: usize = MAX_PHOTO_BYTES.div_ceil(3) * 4;

const BASE64_LENIENT: GeneralPurpose = GeneralPurpose::new(
    &BASE64_STANDARD_ALPHABET,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// The fields Chariox writes of a contact, trimmed; a blank note or organization is `None`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Fields {
    pub(crate) name: String,
    pub(crate) phones: Vec<ContactPhone>,
    pub(crate) emails: Vec<ContactEmail>,
    pub(crate) note: Option<String>,
    pub(crate) organization: Option<String>,
    pub(crate) favorite: bool,
    pub(crate) is_me: bool,
}

/// One content line of a card: `[group.]NAME[;parameter]*:value`.
#[derive(Clone)]
pub(crate) struct Line {
    /// The line as it is written out: as the address book sent it, folds included, or folded
    /// here for a line Chariox wrote.
    text: String,
    /// Optional group prefix in capitals (`item1.TEL` -> `Some("ITEM1")`).
    group: Option<String>,
    /// The property's name in capitals, without its group.
    name: String,
    /// The values of its `TYPE` parameters, in capitals.
    types: Vec<String>,
    /// `ENCODING` parameter in capitals (`QUOTED-PRINTABLE`, `BASE64`, `B`, ...).
    encoding: Option<String>,
    /// `CHARSET` parameter in capitals (`UTF-8`, `ISO-8859-1`, ...).
    charset: Option<String>,
    /// `MEDIATYPE` parameter in lower case (`image/jpeg`, ...).
    mediatype: Option<String>,
    /// The value as written, escapes included.
    value: String,
}

impl Line {
    /// Reads one unfolded line. A line without a colon is kept as a name without a value.
    fn parse(unfolded: &str) -> Self {
        let (head, value) = match find_unquoted(unfolded, ':') {
            Some(colon) => (&unfolded[..colon], &unfolded[colon + 1..]),
            None => (unfolded, ""),
        };
        let mut parts = split_unquoted(head, ';').into_iter();
        let raw_name = parts.next().unwrap_or_default().trim();
        let (group, name) = match raw_name.rsplit_once('.') {
            Some((grp, prop)) if !grp.is_empty() => (
                Some(grp.trim().to_ascii_uppercase()),
                prop.trim().to_ascii_uppercase(),
            ),
            _ => (None, raw_name.to_ascii_uppercase()),
        };
        let mut types = Vec::new();
        let mut encoding = None;
        let mut charset = None;
        let mut mediatype = None;
        for parameter in parts {
            let parameter = parameter.trim();
            if parameter.is_empty() {
                continue;
            }
            match parameter.split_once('=') {
                Some((key, values)) => {
                    let key = key.trim();
                    let cleaned = values.trim().trim_matches('"');
                    if key.eq_ignore_ascii_case("TYPE") {
                        types.extend(
                            values
                                .split(',')
                                .map(|value| value.trim().trim_matches('"').to_ascii_uppercase())
                                .filter(|value| !value.is_empty()),
                        );
                    } else if key.eq_ignore_ascii_case("ENCODING") {
                        if !cleaned.is_empty() {
                            encoding = Some(cleaned.to_ascii_uppercase());
                        }
                    } else if key.eq_ignore_ascii_case("CHARSET") {
                        if !cleaned.is_empty() {
                            charset = Some(cleaned.to_ascii_uppercase());
                        }
                    } else if key.eq_ignore_ascii_case("MEDIATYPE") && !cleaned.is_empty() {
                        mediatype = Some(cleaned.to_ascii_lowercase());
                    }
                }
                // vCard 2.1 wrote a type or encoding bare: `TEL;CELL:`, `PHOTO;BASE64;JPEG:`.
                None => {
                    let upper = parameter.trim_matches('"').to_ascii_uppercase();
                    match upper.as_str() {
                        "QUOTED-PRINTABLE" | "BASE64" | "B" => {
                            encoding = Some(upper);
                        }
                        "8BIT" | "7BIT" | "UTF-8" | "UTF8" => {}
                        _ => {
                            types.extend(
                                upper
                                    .split(',')
                                    .map(str::trim)
                                    .filter(|value| !value.is_empty())
                                    .map(str::to_owned),
                            );
                        }
                    }
                }
            }
        }
        Self {
            text: unfolded.to_owned(),
            group,
            name,
            types,
            encoding,
            charset,
            mediatype,
            value: value.to_owned(),
        }
    }

    /// The line in one settled form, whoever wrote it last: the address book folds a long line anew, changes the order
    /// of its parameters from one read to the next and notes on a number how it reads it.
    fn settled(&self) -> String {
        let reads = self.text.replace("\r\n ", "").replace("\r\n\t", "");
        let Some(colon) = find_unquoted(&reads, ':').filter(|_| !reads.contains('\n')) else {
            return self.text.clone();
        };
        let mut parameters = split_unquoted(&reads[..colon], ';');
        let name = parameters.remove(0);
        parameters.retain(|parameter| !parameter.starts_with("X-EVOLUTION-E164="));
        parameters.sort_unstable();
        parameters.insert(0, name);
        fold(&format!("{}{}", parameters.join(";"), &reads[colon..]))
    }

    /// A line Chariox writes: `head` is the name with its parameters, `text` the plain value.
    fn written(head: &str, text: &str) -> Self {
        Self::structured(head, &escape(text))
    }

    /// A line Chariox writes whose value is already escaped, as a structured value is.
    fn structured(head: &str, value: &str) -> Self {
        let mut line = Self::parse(&format!("{head}:{value}"));
        line.text = fold(&line.text);
        line
    }

    fn is_quoted_printable(&self) -> bool {
        self.encoding
            .as_deref()
            .is_some_and(|enc| enc.eq_ignore_ascii_case("QUOTED-PRINTABLE"))
    }

    fn is_base64(&self) -> bool {
        self.encoding
            .as_deref()
            .is_some_and(|enc| enc.eq_ignore_ascii_case("B") || enc.eq_ignore_ascii_case("BASE64"))
    }

    /// The text the value stands for, without the blanks around it.
    fn text(&self) -> String {
        if self.is_quoted_printable() {
            decode_quoted_printable(&self.value, self.charset.as_deref())
                .replace("\r\n", "\n")
                .trim()
                .to_owned()
        } else {
            unescape(&self.value).trim().to_owned()
        }
    }

    fn components(&self) -> Vec<String> {
        if self.is_quoted_printable() {
            split_unescaped(&self.value, ';')
                .into_iter()
                .map(|part| {
                    decode_quoted_printable(&part, self.charset.as_deref()).replace("\r\n", "\n")
                })
                .collect()
        } else {
            components(&self.value)
        }
    }

    fn phone_with_labels(&self, ab_labels: &HashMap<String, String>) -> ContactPhone {
        let has = |kind: &str| self.types.iter().any(|value| value == kind);
        let group_label = self
            .group
            .as_deref()
            .and_then(|group| ab_labels.get(group))
            .and_then(|label| parse_ab_phone_label(label));
        let label = if has("CELL") {
            Some(ContactPhoneLabel::Mobile)
        } else if has("WORK") {
            Some(ContactPhoneLabel::Work)
        } else if has("HOME") {
            Some(ContactPhoneLabel::Home)
        } else if group_label.is_some() {
            group_label
        } else if self.types.iter().any(|value| value != "PREF") {
            Some(ContactPhoneLabel::Other)
        } else {
            None
        };
        ContactPhone {
            number: strip_uri_prefix(&self.text(), "tel:"),
            label,
        }
    }

    fn email_with_labels(&self, ab_labels: &HashMap<String, String>) -> ContactEmail {
        let has = |kind: &str| self.types.iter().any(|value| value == kind);
        let group_label = self
            .group
            .as_deref()
            .and_then(|group| ab_labels.get(group))
            .and_then(|label| parse_ab_email_label(label));
        let label = if has("WORK") {
            Some(ContactEmailLabel::Work)
        } else if has("HOME") || has("PERSONAL") {
            Some(ContactEmailLabel::Home)
        } else if group_label.is_some() {
            group_label
        } else if self
            .types
            .iter()
            .any(|value| value != "PREF" && value != "INTERNET")
        {
            Some(ContactEmailLabel::Other)
        } else {
            None
        };
        ContactEmail {
            address: strip_uri_prefix(&self.text(), "mailto:"),
            label,
        }
    }

    /// Rewrites an extra vCard 2.1 QP line into a clean vCard 3.0 UTF-8 line.
    fn normalize_extra_for_vcard3(&self) -> Self {
        if !self.is_quoted_printable() {
            return self.clone();
        }
        let head = match find_unquoted(&self.text, ':') {
            Some(colon) => &self.text[..colon],
            None => return self.clone(),
        };
        let mut kept_parts = Vec::new();
        for (index, part) in split_unquoted(head, ';').into_iter().enumerate() {
            if index == 0 {
                kept_parts.push(part.trim().to_owned());
                continue;
            }
            let trimmed = part.trim();
            if trimmed.eq_ignore_ascii_case("QUOTED-PRINTABLE") {
                continue;
            }
            if let Some((key, _)) = trimmed.split_once('=') {
                let key = key.trim();
                if key.eq_ignore_ascii_case("ENCODING") || key.eq_ignore_ascii_case("CHARSET") {
                    continue;
                }
            }
            kept_parts.push(trimmed.to_owned());
        }
        let clean_head = kept_parts.join(";");
        if matches!(self.name.as_str(), "ADR" | "CATEGORIES") {
            let joined = self
                .components()
                .into_iter()
                .map(|part| escape(&part))
                .collect::<Vec<_>>()
                .join(";");
            Self::structured(&clean_head, &joined)
        } else {
            Self::written(&clean_head, &self.text())
        }
    }
}

fn strip_uri_prefix(text: &str, prefix: &str) -> String {
    let trimmed = text.trim();
    if let Some(rest) = trimmed
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .and_then(|_| trimmed.get(prefix.len()..))
    {
        rest.trim().to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn strip_ab_label_wrapper(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("_$!<")
        .and_then(|rest| rest.strip_suffix(">!$_"))
        .unwrap_or(trimmed)
        .trim()
}

fn parse_ab_phone_label(raw: &str) -> Option<ContactPhoneLabel> {
    let clean = strip_ab_label_wrapper(raw);
    if clean.is_empty() {
        return None;
    }
    if clean.eq_ignore_ascii_case("mobile")
        || clean.eq_ignore_ascii_case("cell")
        || clean.eq_ignore_ascii_case("iphone")
    {
        Some(ContactPhoneLabel::Mobile)
    } else if clean.eq_ignore_ascii_case("home") {
        Some(ContactPhoneLabel::Home)
    } else if clean.eq_ignore_ascii_case("work") || clean.eq_ignore_ascii_case("office") {
        Some(ContactPhoneLabel::Work)
    } else {
        Some(ContactPhoneLabel::Other)
    }
}

fn parse_ab_email_label(raw: &str) -> Option<ContactEmailLabel> {
    let clean = strip_ab_label_wrapper(raw);
    if clean.is_empty() {
        return None;
    }
    if clean.eq_ignore_ascii_case("home") || clean.eq_ignore_ascii_case("personal") {
        Some(ContactEmailLabel::Home)
    } else if clean.eq_ignore_ascii_case("work") || clean.eq_ignore_ascii_case("office") {
        Some(ContactEmailLabel::Work)
    } else {
        Some(ContactEmailLabel::Other)
    }
}

/// The `TYPE` values GNOME Contacts and Evolution show each phone label for.
fn phone_head(label: Option<ContactPhoneLabel>) -> &'static str {
    match label {
        None => "TEL",
        Some(ContactPhoneLabel::Mobile) => "TEL;TYPE=CELL",
        Some(ContactPhoneLabel::Home) => "TEL;TYPE=HOME,VOICE",
        Some(ContactPhoneLabel::Work) => "TEL;TYPE=WORK,VOICE",
        Some(ContactPhoneLabel::Other) => "TEL;TYPE=VOICE",
    }
}

fn email_head(label: Option<ContactEmailLabel>) -> &'static str {
    match label {
        None => "EMAIL",
        Some(ContactEmailLabel::Home) => "EMAIL;TYPE=HOME",
        Some(ContactEmailLabel::Work) => "EMAIL;TYPE=WORK",
        Some(ContactEmailLabel::Other) => "EMAIL;TYPE=OTHER",
    }
}

/// Splits a multi-contact `.vcf` text into individual `BEGIN:VCARD` .. `END:VCARD` blocks,
/// ignoring BOM, blank lines and text outside cards.
pub(crate) fn split_vcards(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut cards = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let folded = line.starts_with([' ', '\t']);
        if !folded {
            let trimmed = line.trim();
            if trimmed.eq_ignore_ascii_case("BEGIN:VCARD") {
                current = Some(vec![trimmed]);
                continue;
            }
            if trimmed.eq_ignore_ascii_case("END:VCARD") {
                if let Some(mut lines) = current.take() {
                    lines.push(trimmed);
                    cards.push(lines.join("\r\n"));
                }
                continue;
            }
        }
        if let Some(lines) = current.as_mut() {
            lines.push(line);
        }
    }
    cards
}

/// One contact's card: the lines between `BEGIN:VCARD` and `END:VCARD`, in their order.
#[derive(Clone)]
pub(crate) struct Card {
    lines: Vec<Line>,
}

impl Card {
    /// A card for a contact that is not in the address book yet; the address book gives it its id.
    pub(crate) fn new(fields: &Fields) -> Self {
        let mut card = Self {
            lines: vec![Line::written("VERSION", "3.0")],
        };
        card.set(fields);
        card
    }

    /// Reads a card leniently, as the phone's own apps do: what is no content line is skipped.
    /// Supports RFC 2425/6350 folding, vCard 2.1 `QUOTED-PRINTABLE` soft line breaks, and
    /// vCard 2.1 base64 `PHOTO` continuation blocks.
    pub(crate) fn parse(text: &str) -> Self {
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
        // Each line as it came and as it reads with its folds taken out. A fold is a line break
        // followed by one blank, which belongs to the fold and not to the value.
        let mut unfolded: Vec<(String, String)> = Vec::new();
        let mut in_qp_soft_break = false;
        let mut in_raw_b64_photo = false;
        for physical in text.split('\n') {
            let physical = physical.strip_suffix('\r').unwrap_or(physical);
            if in_qp_soft_break {
                if let Some((came, reads)) = unfolded.last_mut() {
                    came.push_str("\r\n");
                    came.push_str(physical);
                    if reads.ends_with('=') {
                        reads.pop();
                    }
                    reads.push_str(physical);
                    in_qp_soft_break = physical.ends_with('=');
                    continue;
                }
                in_qp_soft_break = false;
            }
            if let (Some(continued), Some((came, reads))) =
                (physical.strip_prefix([' ', '\t']), unfolded.last_mut())
            {
                came.push_str("\r\n");
                came.push_str(physical);
                reads.push_str(continued);
                if has_quoted_printable_head(reads) && physical.ends_with('=') {
                    in_qp_soft_break = true;
                }
                continue;
            }
            if physical.trim().is_empty() {
                in_raw_b64_photo = false;
                in_qp_soft_break = false;
                continue;
            }
            if in_raw_b64_photo && looks_like_raw_base64(physical) {
                if let Some((came, reads)) = unfolded.last_mut() {
                    came.push_str("\r\n");
                    came.push_str(physical);
                    reads.push_str(physical);
                    continue;
                }
            }
            in_qp_soft_break = has_quoted_printable_head(physical) && physical.ends_with('=');
            in_raw_b64_photo = is_base64_photo_head(physical);
            unfolded.push((physical.to_owned(), physical.to_owned()));
        }
        let mut lines: Vec<Line> = unfolded
            .into_iter()
            .map(|(came, reads)| Line {
                text: came,
                ..Line::parse(&reads)
            })
            .collect();
        // Only the card's own frame goes: a card nested in a value stays as it came.
        let frame = |line: &Line, name: &str| {
            line.name == name && line.value.trim().eq_ignore_ascii_case("VCARD")
        };
        if lines.first().is_some_and(|line| frame(line, "BEGIN")) {
            lines.remove(0);
        }
        if lines.last().is_some_and(|line| frame(line, "END")) {
            lines.pop();
        }
        Self { lines }
    }

    /// The card as the address book takes it.
    pub(crate) fn to_text(&self) -> String {
        let mut text = String::from("BEGIN:VCARD\r\n");
        for line in &self.lines {
            text.push_str(&line.text);
            text.push_str("\r\n");
        }
        text.push_str("END:VCARD");
        text
    }

    /// Builds a clean vCard 3.0 card ready to be created in EDS from an imported card,
    /// preserving normalized inline photo and non-managed extra properties (addresses, birthday,
    /// custom `X-` lines) while stripping source `UID`/`REV`/`X-ABLabel`.
    pub(crate) fn to_imported_vcard3(&self, sanitized: &Fields) -> Self {
        let mut out = Self::new(sanitized);
        if let Some(photo_line) = self.normalized_photo_line() {
            out.lines.push(photo_line);
        }
        for line in &self.lines {
            if matches!(
                line.name.as_str(),
                "VERSION"
                    | "UID"
                    | "REV"
                    | "FN"
                    | "N"
                    | "TEL"
                    | "EMAIL"
                    | "NOTE"
                    | "ORG"
                    | "PHOTO"
                    | "X-FOLKS-FAVOURITE"
                    | "X-EVOLUTION-STARRED"
                    | "X-CHARIOX-MY-CARD"
                    | "X-ABLABEL"
            ) {
                continue;
            }
            if find_unquoted(&line.text, ':').is_none() {
                continue;
            }
            out.lines.push(line.normalize_extra_for_vcard3());
        }
        out
    }

    /// The other names of the contact. The address book holds them as one text and escapes the commas between them, so
    /// every comma parts two names.
    pub(crate) fn aliases(&self) -> Vec<String> {
        self.named("NICKNAME")
            .flat_map(|line| {
                let names = line.text();
                names.split(',').map(str::to_owned).collect::<Vec<_>>()
            })
            .map(|alias| alias.trim().to_owned())
            .filter(|alias| !alias.is_empty())
            .collect()
    }

    pub(crate) fn set_aliases(&mut self, aliases: &[String]) {
        if self.aliases() != aliases {
            let value: Vec<String> = aliases.iter().map(|alias| escape(alias)).collect();
            let line = (!value.is_empty()).then(|| Line::structured("NICKNAME", &value.join(",")));
            self.replace("NICKNAME", line);
        }
    }

    /// The lines Chariox reads nothing from, each in its settled form: an address, a birthday, what another app added. Not
    /// among them is what the address book itself writes on every card, and the photo.
    pub(crate) fn other_lines(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter(|line| is_other(line))
            .map(Line::settled)
            .collect()
    }

    /// Makes the card hold these other lines; one it holds already stays in its place.
    pub(crate) fn set_other_lines(&mut self, wanted: &[String]) {
        self.lines
            .retain(|line| !is_other(line) || wanted.contains(&line.settled()));
        let held = self.other_lines();
        for text in wanted.iter().filter(|text| !held.contains(text)) {
            self.lines.extend(Card::parse(text).lines);
        }
    }

    /// The id of the contact this card was written for from here.
    pub(crate) fn chariox_id(&self) -> Option<String> {
        self.value(CHARIOX_ID).map(Line::text)
    }

    pub(crate) fn set_chariox_id(&mut self, id: Option<&str>) {
        self.replace(CHARIOX_ID, id.map(|id| Line::written(CHARIOX_ID, id)));
    }

    fn named(&self, name: &'static str) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(move |line| line.name == name)
    }

    /// The first line of this name that holds a value.
    fn value(&self, name: &'static str) -> Option<&Line> {
        self.named(name).find(|line| !line.value.trim().is_empty())
    }

    /// Map of Apple grouped labels (`item1.X-ABLabel:_$!<Mobile>!$_`).
    fn ab_labels(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for line in self.named("X-ABLABEL") {
            if let Some(group) = &line.group {
                let text = line.text();
                if !text.is_empty() {
                    map.entry(group.clone()).or_insert(text);
                }
            }
        }
        map
    }

    /// The address book's id of the contact.
    #[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
    pub(crate) fn id(&self) -> Option<String> {
        self.value("UID").map(Line::text)
    }

    /// The name the phone's apps show: the formatted name, or for a card that has none its
    /// structured name in reading order. Empty for a card saved with a number or address only.
    pub(crate) fn name(&self) -> String {
        if let Some(formatted) = self.value("FN") {
            return formatted.text();
        }
        let Some(structured) = self.value("N") else {
            return String::new();
        };
        // `N` is family; given; additional; prefixes; suffixes.
        let parts = structured.components();
        [3, 1, 2, 0, 4]
            .into_iter()
            .filter_map(|index| parts.get(index))
            .map(|part| part.trim())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(crate) fn phones(&self) -> Vec<ContactPhone> {
        let ab_labels = self.ab_labels();
        self.named("TEL")
            .map(|line| line.phone_with_labels(&ab_labels))
            .filter(|phone| !phone.number.is_empty())
            .collect()
    }

    pub(crate) fn emails(&self) -> Vec<ContactEmail> {
        let ab_labels = self.ab_labels();
        self.named("EMAIL")
            .map(|line| line.email_with_labels(&ab_labels))
            .filter(|email| !email.address.is_empty())
            .collect()
    }

    pub(crate) fn note(&self) -> Option<String> {
        self.value("NOTE").map(Line::text)
    }

    /// The organization's name; its departments, which follow in the same value, are not read.
    pub(crate) fn organization(&self) -> Option<String> {
        self.named("ORG")
            .filter_map(|line| line.components().into_iter().next())
            .map(|name| name.trim().to_owned())
            .find(|name| !name.is_empty())
    }

    /// Whether the contact is starred / favourite (GNOME Contacts `X-FOLKS-FAVOURITE` or
    /// Evolution `X-EVOLUTION-STARRED`).
    pub(crate) fn favorite(&self) -> bool {
        let mut saw_folks = false;
        let mut folks_true = false;
        for line in self.named("X-FOLKS-FAVOURITE") {
            saw_folks = true;
            if is_truthy(&line.text()) {
                folks_true = true;
            }
        }
        if saw_folks {
            return folks_true;
        }
        self.named("X-EVOLUTION-STARRED")
            .any(|line| is_truthy(&line.text()))
    }

    /// Whether this contact is the owner's My Card (`X-CHARIOX-MY-CARD`).
    pub(crate) fn is_me(&self) -> bool {
        self.named("X-CHARIOX-MY-CARD")
            .any(|line| is_truthy(&line.text()))
    }

    /// Builds a clean vCard 3.0 `PHOTO;ENCODING=b;TYPE=<SUBTYPE>:<b64>` line if this card has a
    /// valid inline photo.
    pub(crate) fn normalized_photo_line(&self) -> Option<Line> {
        self.named("PHOTO")
            .find_map(|line| Some(photo_line(&inline_photo(line)?)))
    }

    /// The photo that is on the card itself.
    pub(crate) fn photo_on_card(&self) -> Option<Vec<u8>> {
        self.named("PHOTO").find_map(inline_photo)
    }

    /// The photo's bytes, from the card or from the file evolution-data-server moved them to.
    pub(crate) fn photo_bytes(&self) -> Option<Vec<u8>> {
        self.named("PHOTO").find_map(|line| {
            inline_photo(line).or_else(|| {
                let bytes = read_photo_file(&photo_file(line)?, MAX_PHOTO_BYTES).ok()?;
                is_photo(&bytes).then_some(bytes)
            })
        })
    }

    /// The photo that is in a file beside the address book and not on the card.
    pub(crate) fn photo_file(&self) -> Option<PathBuf> {
        self.named("PHOTO").find_map(photo_file)
    }

    /// Puts this photo on the card, or takes the card's off.
    pub(crate) fn set_photo(&mut self, photo: Option<&[u8]>) {
        self.replace("PHOTO", photo.map(photo_line));
    }

    /// Whether this card already carries any non-empty `PHOTO` line (inline or URI).
    pub(crate) fn has_photo_line(&self) -> bool {
        self.named("PHOTO")
            .any(|line| !line.value.trim().is_empty())
    }

    /// Reads all Chariox-managed fields from the card.
    pub(crate) fn fields(&self) -> Fields {
        Fields {
            name: self.name(),
            phones: self.phones(),
            emails: self.emails(),
            note: self.note(),
            organization: self.organization(),
            favorite: self.favorite(),
            is_me: self.is_me(),
        }
    }

    /// Makes the card hold these fields. A field that already reads the same keeps its lines as
    /// they came, with whatever else they carry: a number's own parameters, a name's structure,
    /// an organization's departments. Lines of other properties (including `PHOTO`) are never
    /// touched.
    pub(crate) fn set(&mut self, fields: &Fields) {
        if self.name() != fields.name {
            let name = (!fields.name.is_empty()).then_some(fields.name.as_str());
            self.replace("FN", name.map(|name| Line::written("FN", name)));
            self.replace(
                "N",
                name.map(|name| Line::structured("N", &structured_name(name))),
            );
        }
        let ab_labels = self.ab_labels();
        let mut kept: Vec<Line> = self.named("TEL").cloned().collect();
        let phones: Vec<Line> = fields
            .phones
            .iter()
            .map(|phone| {
                match kept
                    .iter()
                    .position(|line| line.phone_with_labels(&ab_labels) == *phone)
                {
                    Some(same) => kept.remove(same),
                    None => Line::written(phone_head(phone.label), &phone.number),
                }
            })
            .collect();
        self.replace("TEL", phones);
        let mut kept: Vec<Line> = self.named("EMAIL").cloned().collect();
        let emails: Vec<Line> = fields
            .emails
            .iter()
            .map(|email| {
                match kept
                    .iter()
                    .position(|line| line.email_with_labels(&ab_labels) == *email)
                {
                    Some(same) => kept.remove(same),
                    None => Line::written(email_head(email.label), &email.address),
                }
            })
            .collect();
        self.replace("EMAIL", emails);
        if self.note() != fields.note {
            let note = fields.note.as_deref();
            self.replace("NOTE", note.map(|note| Line::written("NOTE", note)));
        }
        if self.organization() != fields.organization {
            let organization = fields.organization.as_deref();
            self.replace("ORG", organization.map(|name| Line::written("ORG", name)));
        }
        if self.favorite() != fields.favorite {
            if fields.favorite {
                self.replace(
                    "X-FOLKS-FAVOURITE",
                    Some(Line::written("X-FOLKS-FAVOURITE", "true")),
                );
            } else {
                self.replace("X-FOLKS-FAVOURITE", None);
                self.replace("X-EVOLUTION-STARRED", None);
            }
        }
        if self.is_me() != fields.is_me {
            if fields.is_me {
                self.replace(
                    "X-CHARIOX-MY-CARD",
                    Some(Line::written("X-CHARIOX-MY-CARD", "true")),
                );
            } else {
                self.replace("X-CHARIOX-MY-CARD", None);
            }
        }
    }

    /// Puts `lines` where the first line of this name was, or at the end of the card, and
    /// takes every line of this name that was there out.
    fn replace(&mut self, name: &str, lines: impl IntoIterator<Item = Line>) {
        let place = self
            .lines
            .iter()
            .position(|line| line.name == name)
            .unwrap_or(self.lines.len());
        self.lines.retain(|line| line.name != name);
        self.lines.splice(place..place, lines);
    }
}

/// Whether two texts are one card as the address book holds it: the order of the lines and the form they are written
/// in say nothing.
pub(crate) fn is_same_card(one: &str, other: &str) -> bool {
    let settled = |text: &str| {
        let mut lines: Vec<String> = Card::parse(text).lines.iter().map(Line::settled).collect();
        lines.sort_unstable();
        lines
    };
    one == other || settled(one) == settled(other)
}

const CHARIOX_ID: &str = "X-CHARIOX-ID";

fn is_other(line: &Line) -> bool {
    !matches!(
        line.name.as_str(),
        "VERSION"
            | "PRODID"
            | "UID"
            | "REV"
            | "FN"
            | "N"
            | "NICKNAME"
            | "TEL"
            | "EMAIL"
            | "NOTE"
            | "ORG"
            | "PHOTO"
            | "X-FOLKS-FAVOURITE"
            | "X-EVOLUTION-STARRED"
            | "X-EVOLUTION-FILE-AS"
            | "X-CHARIOX-MY-CARD"
            | CHARIOX_ID
    )
}

fn is_truthy(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.eq_ignore_ascii_case("true") || trimmed == "1" || trimmed.eq_ignore_ascii_case("yes")
}

/// Checks if a physical line header carries `QUOTED-PRINTABLE` encoding.
fn has_quoted_printable_head(line: &str) -> bool {
    let Some(colon) = find_unquoted(line, ':') else {
        return false;
    };
    let head = &line[..colon];
    split_unquoted(head, ';').into_iter().skip(1).any(|param| {
        let trimmed = param.trim();
        if trimmed.eq_ignore_ascii_case("QUOTED-PRINTABLE") {
            return true;
        }
        trimmed.split_once('=').is_some_and(|(key, value)| {
            key.trim().eq_ignore_ascii_case("ENCODING")
                && value
                    .trim()
                    .trim_matches('"')
                    .eq_ignore_ascii_case("QUOTED-PRINTABLE")
        })
    })
}

/// Checks if a physical line header starts an inline base64 `PHOTO` property.
fn is_base64_photo_head(line: &str) -> bool {
    let Some(colon) = find_unquoted(line, ':') else {
        return false;
    };
    let head = &line[..colon];
    let mut parts = split_unquoted(head, ';').into_iter();
    let raw_name = parts.next().unwrap_or_default().trim();
    let prop = raw_name.rsplit('.').next().unwrap_or(raw_name).trim();
    if !prop.eq_ignore_ascii_case("PHOTO") {
        return false;
    }
    parts.any(|param| {
        let trimmed = param.trim();
        if trimmed.eq_ignore_ascii_case("BASE64") || trimmed.eq_ignore_ascii_case("B") {
            return true;
        }
        trimmed.split_once('=').is_some_and(|(key, value)| {
            let value = value.trim().trim_matches('"');
            key.trim().eq_ignore_ascii_case("ENCODING")
                && (value.eq_ignore_ascii_case("BASE64") || value.eq_ignore_ascii_case("B"))
        })
    })
}

fn looks_like_raw_base64(line: &str) -> bool {
    !line.is_empty()
        && !line.contains(':')
        && line
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
}

fn normalize_image_subtype(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    let sub = lower.strip_prefix("image/").unwrap_or(&lower);
    match sub {
        "jpeg" | "jpg" => Some("jpeg"),
        "png" => Some("png"),
        "webp" => Some("webp"),
        "gif" => Some("gif"),
        _ => None,
    }
}

fn sniff_image_subtype(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        Some("jpeg")
    } else if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        Some("png")
    } else if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn base64_text(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Whether a card with these bytes as its photo reads them again.
pub(crate) fn is_photo(bytes: &[u8]) -> bool {
    bytes.len() <= MAX_PHOTO_BYTES && sniff_image_subtype(bytes).is_some()
}

fn photo_line(bytes: &[u8]) -> Line {
    let head = match sniff_image_subtype(bytes) {
        Some(subtype) => format!("PHOTO;ENCODING=b;TYPE={}", subtype.to_ascii_uppercase()),
        None => "PHOTO;ENCODING=b".to_owned(),
    };
    Line::structured(&head, &base64_text(bytes))
}

/// evolution-data-server takes a photo off the card it is given, keeps it in its own directory and leaves the file's
/// address on the card. No other file is read: a card can come from anyone.
fn photo_file(line: &Line) -> Option<PathBuf> {
    let path = url::Url::parse(&line.text()).ok()?.to_file_path().ok()?;
    let is_its_own = path
        .components()
        .zip(path.components().skip(1))
        .any(|(one, next)| one.as_os_str() == "evolution" && next.as_os_str() == "addressbook");
    is_its_own.then_some(path)
}

pub(crate) fn read_photo_file(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    let file = crate::blob_store::open_regular(path)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
    }
    Ok(bytes)
}

fn inline_photo(line: &Line) -> Option<Vec<u8>> {
    let raw_value = line.value.trim();
    if raw_value.is_empty() {
        return None;
    }
    let payload = if let Some(rest) = raw_value
        .get(..5)
        .filter(|head| head.eq_ignore_ascii_case("data:"))
        .and_then(|_| raw_value.get(5..))
    {
        let (meta, data) = rest.split_once(',')?;
        let mut meta_parts = meta.split(';');
        let mime = meta_parts.next()?.trim();
        if !meta_parts.any(|part| part.trim().eq_ignore_ascii_case("base64"))
            || !mime.to_ascii_lowercase().starts_with("image/")
        {
            return None;
        }
        normalize_image_subtype(mime)?;
        data
    } else if line.is_base64() {
        let kinds = line.types.iter().filter(|kind| *kind != "PREF");
        for kind in kinds.chain(line.mediatype.as_ref()) {
            normalize_image_subtype(kind)?;
        }
        raw_value
    } else {
        return None;
    };

    let clean_input: String = payload
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    if clean_input.is_empty() || clean_input.len() > MAX_PHOTO_B64_CHARS {
        return None;
    }
    let decoded = BASE64_LENIENT.decode(clean_input.as_bytes()).ok()?;
    if decoded.is_empty() || decoded.len() > MAX_PHOTO_BYTES {
        return None;
    }
    sniff_image_subtype(&decoded)?;
    Some(decoded)
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_quoted_printable(value: &str, charset: Option<&str>) -> String {
    let raw = value.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == b'=' {
            if index + 2 < raw.len() {
                if let (Some(hi), Some(lo)) = (
                    decode_hex_nibble(raw[index + 1]),
                    decode_hex_nibble(raw[index + 2]),
                ) {
                    bytes.push((hi << 4) | lo);
                    index += 3;
                    continue;
                }
            }
            if index + 2 < raw.len() && raw[index + 1] == b'\r' && raw[index + 2] == b'\n' {
                index += 3;
                continue;
            }
            if index + 1 < raw.len() && raw[index + 1] == b'\n' {
                index += 2;
                continue;
            }
        }
        bytes.push(raw[index]);
        index += 1;
    }
    let force_latin1 = charset.is_some_and(|cs| {
        cs.eq_ignore_ascii_case("ISO-8859-1")
            || cs.eq_ignore_ascii_case("LATIN1")
            || cs.eq_ignore_ascii_case("LATIN-1")
            || cs.eq_ignore_ascii_case("WINDOWS-1252")
    });
    if force_latin1 {
        return bytes.into_iter().map(char::from).collect();
    }
    String::from_utf8(bytes)
        .unwrap_or_else(|error| error.into_bytes().into_iter().map(char::from).collect())
}

/// `N` for a name typed as one text: its last word as the family name and the words before it
/// as the given name, as the address book's own library splits a name it is given whole.
fn structured_name(name: &str) -> String {
    match name.rsplit_once(char::is_whitespace) {
        Some((given, family)) => format!("{};{};;;", escape(family), escape(given.trim_end())),
        None => format!(";{};;;", escape(name)),
    }
}

/// Where `wanted` first stands outside double quotes: a quoted parameter value may hold it.
fn find_unquoted(text: &str, wanted: char) -> Option<usize> {
    let mut quoted = false;
    text.char_indices().find_map(|(index, character)| {
        if character == '"' {
            quoted = !quoted;
        }
        (character == wanted && !quoted).then_some(index)
    })
}

fn split_unquoted(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(index) = find_unquoted(rest, separator) {
        parts.push(&rest[..index]);
        rest = &rest[index + separator.len_utf8()..];
    }
    parts.push(rest);
    parts
}

/// The text an escaped value stands for.
fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            text.push(character);
            continue;
        }
        match characters.next() {
            Some('n' | 'N') => text.push('\n'),
            Some(escaped) => text.push(escaped),
            None => text.push('\\'),
        }
    }
    text
}

/// A text as a value: a comma and a semicolon would split it, a line break would end the line.
fn escape(text: &str) -> String {
    let mut value = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\\' => value.push_str("\\\\"),
            ',' => value.push_str("\\,"),
            ';' => value.push_str("\\;"),
            '\r' => {
                if characters.peek() == Some(&'\n') {
                    characters.next();
                }
                value.push_str("\\n");
            }
            '\n' => value.push_str("\\n"),
            plain => value.push(plain),
        }
    }
    value
}

fn split_unescaped(value: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => {
                part.push(character);
                part.extend(characters.next());
            }
            split if split == separator => parts.push(std::mem::take(&mut part)),
            plain => part.push(plain),
        }
    }
    parts.push(part);
    parts
}

/// The parts of a structured value such as `N` or `ORG`: split at each semicolon that is not
/// escaped, each part as the text it stands for.
fn components(value: &str) -> Vec<String> {
    split_unescaped(value, ';')
        .into_iter()
        .map(|part| unescape(&part))
        .collect()
}

/// Folds a line as vCard asks: at most 75 bytes on each line, a fold being a line break and one
/// blank, and never inside a character.
fn fold(line: &str) -> String {
    const WIDTH: usize = 75;
    let mut folded = String::with_capacity(line.len() + line.len() / WIDTH * 3);
    let mut width = 0;
    for character in line.chars() {
        if width + character.len_utf8() > WIDTH {
            folded.push_str("\r\n ");
            width = 1;
        }
        folded.push(character);
        width += character.len_utf8();
    }
    folded
}
