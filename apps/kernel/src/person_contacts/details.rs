use crate::device::same_phone_number;
use crate::local::{ContactDetails, ContactEmail, ContactHandle, ContactPhone};
use serde::{Deserialize, Serialize};

/// A contact as a person or an address book states it, without its history.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Details {
    /// Empty for a contact saved with a number or address only.
    pub(crate) name: String,
    pub(crate) organization: Option<String>,
    pub(crate) note: Option<String>,
    /// The sha256 of the photo's file.
    pub(crate) photo: Option<String>,
    pub(crate) favorite: bool,
    /// The person's own card.
    pub(crate) is_me: bool,
    /// Everything a contact can have several of, in the person's order.
    pub(crate) items: Vec<Item>,
}

impl std::fmt::Debug for Details {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Details")
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}

impl From<ContactDetails> for Details {
    fn from(contact: ContactDetails) -> Self {
        let phones = contact.phones.into_iter().map(Item::Phone);
        let emails = contact.emails.into_iter().map(Item::Email);
        let aliases = contact.aliases.into_iter().map(Item::Alias);
        let handles = contact.handles.into_iter().map(Item::Handle);
        Self {
            name: contact.name,
            organization: contact.organization,
            note: contact.note,
            photo: contact.photo,
            favorite: contact.favorite,
            is_me: contact.is_me,
            items: phones.chain(emails).chain(aliases).chain(handles).collect(),
        }
    }
}

impl From<&Details> for ContactDetails {
    fn from(details: &Details) -> Self {
        let mut contact = Self {
            name: details.name.clone(),
            organization: details.organization.clone(),
            note: details.note.clone(),
            photo: details.photo.clone(),
            favorite: details.favorite,
            is_me: details.is_me,
            ..Self::default()
        };
        for item in &details.items {
            match item {
                Item::Phone(phone) => contact.phones.push(phone.clone()),
                Item::Email(email) => contact.emails.push(email.clone()),
                Item::Alias(alias) => contact.aliases.push(alias.clone()),
                Item::Handle(handle) => contact.handles.push(handle.clone()),
                Item::CardLine(_) | Item::NotSameAs(_) | Item::JoinedId(_) => {}
            }
        }
        contact
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Item {
    Phone(ContactPhone),
    Email(ContactEmail),
    /// Another name the person goes by.
    Alias(String),
    Handle(ContactHandle),
    /// A line of the contact's card that Chariox does not read, kept as it came.
    CardLine(String),
    /// The person said that the contact with this id is somebody else.
    NotSameAs(String),
    /// The contact with this id became part of this one: its id still finds the person.
    JoinedId(String),
}

impl Item {
    /// Two items with one key are the same item, written again: a number with other spaces or another label.
    pub(super) fn key(&self) -> String {
        match self {
            Self::Phone(phone) => format!("phone:{}", dialled(&phone.number)),
            Self::Email(email) => format!("email:{}", email.address.trim().to_lowercase()),
            Self::Alias(alias) => format!("alias:{}", alias.trim().to_lowercase()),
            Self::Handle(handle) => format!("handle:{}:{}", handle.namespace, handle.value),
            Self::CardLine(line) => format!("line:{line}"),
            Self::NotSameAs(id) => format!("not:{id}"),
            Self::JoinedId(id) => format!("joined:{id}"),
        }
    }

    /// Whether both reach the same person the same way, also when a number is written once with its country code and
    /// once without.
    pub(super) fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Phone(one), Self::Phone(other)) => {
                same_phone_number(&one.number, &other.number)
                    || dialled(&one.number) == dialled(&other.number)
            }
            _ => self.key() == other.key(),
        }
    }

    /// Whether `other` is not shown beside this item: it is the same, or the same number without its country code.
    pub(super) fn shows_for(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Phone(shown), Self::Phone(hidden)) => {
                self.key() == other.key()
                    || (has_country_code(&shown.number)
                        && !has_country_code(&hidden.number)
                        && same_phone_number(&shown.number, &hidden.number))
            }
            _ => self.key() == other.key(),
        }
    }
}

pub(super) fn has_country_code(number: &str) -> bool {
    let number = number.trim();
    number.starts_with('+') || number.starts_with("00")
}

/// The number without what only makes it readable. A number without a digit stays as it was written.
fn dialled(number: &str) -> String {
    let number = number.trim();
    if !number.contains(|character: char| character.is_ascii_digit()) {
        return number.to_lowercase();
    }
    number
        .chars()
        .filter(|character| !character.is_whitespace() && !"-()./".contains(*character))
        .collect()
}
