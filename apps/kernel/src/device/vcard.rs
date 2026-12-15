//! vCard 3.0 (RFC 2426), the form evolution-data-server keeps a contact in: the fields Chariox
//! reads and writes, and every other line of a card carried through exactly as it came, so a
//! change from here never costs the person a photo, an address or what another app added.
use crate::local::{ContactEmail, ContactEmailLabel, ContactPhone, ContactPhoneLabel};

/// The fields Chariox writes of a contact, trimmed; a blank note or organization is `None`.
pub(super) struct Fields {
    pub(super) name: String,
    pub(super) phones: Vec<ContactPhone>,
    pub(super) emails: Vec<ContactEmail>,
    pub(super) note: Option<String>,
    pub(super) organization: Option<String>,
}

/// One content line of a card: `[group.]NAME[;parameter]*:value`.
#[derive(Clone)]
struct Line {
    /// The line as it is written out: as the address book sent it, folds included, or folded
    /// here for a line Chariox wrote.
    text: String,
    /// The property's name in capitals, without its group.
    name: String,
    /// The values of its `TYPE` parameters, in capitals.
    types: Vec<String>,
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
        let name = parts.next().unwrap_or_default();
        let name = name.rsplit('.').next().unwrap_or(name).to_ascii_uppercase();
        let mut types = Vec::new();
        for parameter in parts {
            let values = match parameter.split_once('=') {
                Some((key, values)) if key.trim().eq_ignore_ascii_case("TYPE") => values,
                Some(_) => continue,
                // vCard 2.1 wrote a type bare: `TEL;CELL:`.
                None => parameter,
            };
            types.extend(
                values
                    .split(',')
                    .map(|value| value.trim().trim_matches('"').to_ascii_uppercase())
                    .filter(|value| !value.is_empty()),
            );
        }
        Self {
            text: unfolded.to_owned(),
            name,
            types,
            value: value.to_owned(),
        }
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

    /// The text the value stands for, without the blanks around it.
    fn text(&self) -> String {
        unescape(&self.value).trim().to_owned()
    }

    fn phone(&self) -> ContactPhone {
        let has = |kind: &str| self.types.iter().any(|value| value == kind);
        let label = if has("CELL") {
            Some(ContactPhoneLabel::Mobile)
        } else if has("WORK") {
            Some(ContactPhoneLabel::Work)
        } else if has("HOME") {
            Some(ContactPhoneLabel::Home)
        } else if self.types.iter().any(|value| value != "PREF") {
            Some(ContactPhoneLabel::Other)
        } else {
            None
        };
        ContactPhone {
            number: self.text(),
            label,
        }
    }

    fn email(&self) -> ContactEmail {
        let has = |kind: &str| self.types.iter().any(|value| value == kind);
        let label = if has("WORK") {
            Some(ContactEmailLabel::Work)
        } else if has("HOME") || has("PERSONAL") {
            Some(ContactEmailLabel::Home)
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
            address: self.text(),
            label,
        }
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

/// One contact's card: the lines between `BEGIN:VCARD` and `END:VCARD`, in their order.
pub(super) struct Card {
    lines: Vec<Line>,
}

impl Card {
    /// A card for a contact that is not in the address book yet; the address book gives it its id.
    pub(super) fn new(fields: &Fields) -> Self {
        let mut card = Self {
            lines: vec![Line::written("VERSION", "3.0")],
        };
        card.set(fields);
        card
    }

    /// Reads a card leniently, as the phone's own apps do: what is no content line is skipped.
    pub(super) fn parse(text: &str) -> Self {
        // Each line as it came and as it reads with its folds taken out. A fold is a line break
        // followed by one blank, which belongs to the fold and not to the value.
        let mut unfolded: Vec<(String, String)> = Vec::new();
        for physical in text.split('\n') {
            let physical = physical.strip_suffix('\r').unwrap_or(physical);
            match (physical.strip_prefix([' ', '\t']), unfolded.last_mut()) {
                (Some(continued), Some((came, reads))) => {
                    came.push_str("\r\n");
                    came.push_str(physical);
                    reads.push_str(continued);
                }
                _ if physical.trim().is_empty() => {}
                _ => unfolded.push((physical.to_owned(), physical.to_owned())),
            }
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
    pub(super) fn to_text(&self) -> String {
        let mut text = String::from("BEGIN:VCARD\r\n");
        for line in &self.lines {
            text.push_str(&line.text);
            text.push_str("\r\n");
        }
        text.push_str("END:VCARD");
        text
    }

    fn named(&self, name: &'static str) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(move |line| line.name == name)
    }

    /// The first line of this name that holds a value.
    fn value(&self, name: &'static str) -> Option<&Line> {
        self.named(name).find(|line| !line.value.trim().is_empty())
    }

    /// The address book's id of the contact.
    pub(super) fn id(&self) -> Option<String> {
        self.value("UID").map(Line::text)
    }

    /// The name the phone's apps show: the formatted name, or for a card that has none its
    /// structured name in reading order. Empty for a card saved with a number or address only.
    pub(super) fn name(&self) -> String {
        if let Some(formatted) = self.value("FN") {
            return formatted.text();
        }
        let Some(structured) = self.value("N") else {
            return String::new();
        };
        // `N` is family; given; additional; prefixes; suffixes.
        let parts = components(&structured.value);
        [3, 1, 2, 0, 4]
            .into_iter()
            .filter_map(|index| parts.get(index))
            .map(|part| part.trim())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(super) fn phones(&self) -> Vec<ContactPhone> {
        self.named("TEL")
            .map(Line::phone)
            .filter(|phone| !phone.number.is_empty())
            .collect()
    }

    pub(super) fn emails(&self) -> Vec<ContactEmail> {
        self.named("EMAIL")
            .map(Line::email)
            .filter(|email| !email.address.is_empty())
            .collect()
    }

    pub(super) fn note(&self) -> Option<String> {
        self.value("NOTE").map(Line::text)
    }

    /// The organization's name; its departments, which follow in the same value, are not read.
    pub(super) fn organization(&self) -> Option<String> {
        self.named("ORG")
            .filter_map(|line| components(&line.value).into_iter().next())
            .map(|name| name.trim().to_owned())
            .find(|name| !name.is_empty())
    }

    /// Makes the card hold these fields. A field that already reads the same keeps its lines as
    /// they came, with whatever else they carry: a number's own parameters, a name's structure,
    /// an organization's departments. Lines of other properties are never touched.
    pub(super) fn set(&mut self, fields: &Fields) {
        if self.name() != fields.name {
            let name = (!fields.name.is_empty()).then_some(fields.name.as_str());
            self.replace("FN", name.map(|name| Line::written("FN", name)));
            self.replace(
                "N",
                name.map(|name| Line::structured("N", &structured_name(name))),
            );
        }
        let mut kept: Vec<Line> = self.named("TEL").cloned().collect();
        let phones: Vec<Line> = fields
            .phones
            .iter()
            .map(
                |phone| match kept.iter().position(|line| line.phone() == *phone) {
                    Some(same) => kept.remove(same),
                    None => Line::written(phone_head(phone.label), &phone.number),
                },
            )
            .collect();
        self.replace("TEL", phones);
        let mut kept: Vec<Line> = self.named("EMAIL").cloned().collect();
        let emails: Vec<Line> = fields
            .emails
            .iter()
            .map(
                |email| match kept.iter().position(|line| line.email() == *email) {
                    Some(same) => kept.remove(same),
                    None => Line::written(email_head(email.label), &email.address),
                },
            )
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

/// The parts of a structured value such as `N` or `ORG`: split at each semicolon that is not
/// escaped, each part as the text it stands for.
fn components(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        match character {
            ';' => parts.push(unescape(&std::mem::take(&mut part))),
            '\\' => {
                part.push(character);
                part.extend(characters.next());
            }
            plain => part.push(plain),
        }
    }
    parts.push(unescape(&part));
    parts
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
