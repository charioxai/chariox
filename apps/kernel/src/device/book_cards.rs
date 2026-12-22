//! Contacts of the store as cards of the phone's address book, and back.
use super::vcard::{Card, Fields};
use crate::person_contacts::{Cards, Details, Item};

pub(crate) struct BookCards;

impl Cards for BookCards {
    fn details(&self, card: &str) -> Details {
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

    fn with_details(&self, card: Option<&str>, details: &Details, contact_id: &str) -> String {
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
                // The phone's apps have no place for what an App knows a contact by.
                Item::Handle(_) => {}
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
                card.set_chariox_id(contact_id);
                card
            }
        };
        written.set_aliases(&aliases);
        written.set_other_lines(&lines);
        written.to_text()
    }

    fn contact_id(&self, card: &str) -> Option<String> {
        Card::parse(card).chariox_id()
    }
}
