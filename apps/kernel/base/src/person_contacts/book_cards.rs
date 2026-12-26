// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Contacts of the store as cards of the phone's address book, and back.
use super::vcard::{Card, Fields};
use super::{Cards, Details, Item};

/// Cards with the photos this machine keeps: the photo's bytes for its sha256.
pub struct BookCards<'a>(pub &'a dyn Fn(&str) -> Option<Vec<u8>>);

/// Builds or updates a phone address book vCard without stamping `X-CHARIOX-ID`.
/// When updating an existing card, preserves unknown vCard properties (`CATEGORIES`, `ADR`, `BDAY`,
/// `X-*`) and keeps any existing `PHOTO` unless `photo` explicitly provides replacement bytes.
pub fn card_with_details(
    existing: Option<&str>,
    details: &Details,
    photo: Option<&[u8]>,
) -> String {
    let mut fields = Fields {
        name: details.name.clone(),
        phones: Vec::new(),
        emails: Vec::new(),
        note: details.note.clone(),
        organization: details.organization.clone(),
        favorite: details.favorite,
        is_me: details.is_me,
    };
    let mut aliases = Vec::new();
    let mut lines = Vec::new();
    for item in &details.items {
        match item {
            Item::Phone(phone) => fields.phones.push(phone.clone()),
            Item::Email(email) => fields.emails.push(email.clone()),
            Item::Alias(alias) => aliases.push(alias.clone()),
            Item::CardLine(line) => lines.push(line.clone()),
            Item::Handle(_) | Item::NotSameAs(_) | Item::JoinedId(_) => {}
        }
    }
    let mut card = match existing {
        Some(existing) => {
            let mut card = Card::parse(existing);
            card.set(&fields);
            card
        }
        None => Card::new(&fields),
    };
    card.set_aliases(&aliases);
    if !lines.is_empty() {
        let mut merged = card.other_lines();
        for line in lines {
            if !merged.contains(&line) {
                merged.push(line);
            }
        }
        card.set_other_lines(&merged);
    }
    if let Some(bytes) = photo {
        card.set_photo(Some(bytes));
    }
    card.to_text()
}

/// What a card says, without its photo.
pub fn details_on_card(card: &str) -> Details {
    let card = Card::parse(card);
    let fields = card.fields();
    let phones = fields.phones.into_iter().map(Item::Phone);
    let emails = fields.emails.into_iter().map(Item::Email);
    let aliases = card.aliases().into_iter().map(Item::Alias);
    let lines = card.other_lines().into_iter().map(Item::CardLine);
    Details {
        name: fields.name,
        organization: fields.organization,
        note: fields.note,
        photo: None,
        favorite: fields.favorite,
        is_me: fields.is_me,
        items: phones.chain(emails).chain(aliases).chain(lines).collect(),
    }
}

impl Cards for BookCards<'_> {
    fn details(&self, card: &str) -> Details {
        details_on_card(card)
    }

    fn photo(&self, card: &str, before: Option<&str>) -> Option<String> {
        let card = Card::parse(card);
        if !card.has_photo_line() {
            return None;
        }
        card.photo_bytes()
            .map(|photo| sha256_of(&photo))
            .filter(|sha256| (self.0)(sha256).is_some())
            .or_else(|| before.map(str::to_owned))
    }

    fn with_details(
        &self,
        card: Option<&str>,
        details: &Details,
        contact_id: &str,
        with_photo: bool,
    ) -> String {
        let mut fields = Fields {
            name: details.name.clone(),
            phones: Vec::new(),
            emails: Vec::new(),
            note: details.note.clone(),
            organization: details.organization.clone(),
            favorite: details.favorite,
            is_me: details.is_me,
        };
        let mut aliases = Vec::new();
        let mut lines = Vec::new();
        for item in &details.items {
            match item {
                Item::Phone(phone) => fields.phones.push(phone.clone()),
                Item::Email(email) => fields.emails.push(email.clone()),
                Item::Alias(alias) => aliases.push(alias.clone()),
                Item::CardLine(line) => lines.push(line.clone()),
                // The phone's apps have no place for these.
                Item::Handle(_) | Item::NotSameAs(_) | Item::JoinedId(_) => {}
            }
        }
        let mut written = match card {
            Some(card) => {
                let mut card = Card::parse(card);
                card.set(&fields);
                card
            }
            None => {
                let mut card = Card::new(&fields);
                card.set_chariox_id(Some(contact_id));
                card
            }
        };
        written.set_aliases(&aliases);
        written.set_other_lines(&lines);
        if with_photo {
            match &details.photo {
                None => written.set_photo(None),
                // One that is not here yet waits for the exchange after it came.
                Some(sha256) => {
                    if let Some(bytes) = (self.0)(sha256) {
                        written.set_photo(Some(&bytes));
                    }
                }
            }
        }
        written.to_text()
    }

    fn contact_id(&self, card: &str) -> Option<String> {
        Card::parse(card).chariox_id()
    }
}

impl BookCards<'_> {
    /// The contact as a card for a file, which says nothing of where it was made.
    pub fn exported(&self, details: &Details) -> String {
        let mut card = Card::parse(&self.with_details(None, details, "", true));
        card.set_chariox_id(None);
        card.to_text()
    }
}

pub fn sha256_of(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
