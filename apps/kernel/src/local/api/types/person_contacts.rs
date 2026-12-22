use super::*;
use std::fmt;

/// How many contacts `list` answers with when the request names no `limit`.
pub const PERSON_CONTACTS_LIST_LIMIT: u16 = 50;
/// The most contacts one `list` answers with; `next_offset` leads to the rest.
pub const PERSON_CONTACTS_LIST_LIMIT_MAX: u16 = 2000;

/// Local 1052: the person's contacts, on every machine the person owns. Only the kernel's owner may send it. Watched
/// as the `person_contacts` kernel resource, whose revision moves with every change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonContactsRequest {
    pub command: PersonContactsCommand,
}

/// Contact data is the person's: `Debug` tells the step, ids and counts only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PersonContactsCommand {
    /// The contacts by name. `query` keeps those with it in a name, the organization, an address or a handle, and
    /// those with the number it is, however that is written.
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    Get {
        id: String,
    },
    /// Everyone who has this number, however it is written.
    ByNumber {
        number: String,
    },
    /// Adds a contact; it needs a name, a number, an address or a handle.
    Create {
        contact: ContactDetails,
    },
    /// Changes what differs between `was`, the contact as the editor opened it, and `now`. What another machine
    /// changed in between stays.
    Update {
        id: String,
        was: ContactDetails,
        now: ContactDetails,
    },
    Delete {
        id: String,
    },
    /// The contacts that may be one person. They stay apart until the person answers.
    MaybeOne,
    /// The person's answer: the two become one contact, or are not asked about again.
    AnswerMaybeOne {
        one: String,
        other: String,
        same: bool,
    },
    /// How it stands with the phone's own address book on this machine.
    BookStatus,
    /// Takes every contact of the phone's address book over and keeps both the same from then on; a private copy of
    /// the address book is made first. Happens by itself the first time. Sent after `put_book_back`, or to try again
    /// at once.
    TakeBookOver,
    /// Makes the phone's address book as it was before it was taken over, and ends the exchange. The contacts here
    /// stay.
    PutBookBack,
    /// The person's answer when many contacts were gone from the phone's address book at once: deleted there on
    /// purpose, or lost and to be added again.
    AnswerBookGone {
        deleted: bool,
    },
}

impl fmt::Debug for PersonContactsCommand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "PersonContactsCommand({})",
            self.without_contact()
        )
    }
}

impl PersonContactsCommand {
    /// The command as logs and command records tell it.
    pub(crate) fn without_contact(&self) -> serde_json::Value {
        match self {
            Self::List {
                query,
                limit,
                offset,
            } => serde_json::json!({
                "action": "list", "query": query.as_ref().map(|_| "[redacted]"),
                "limit": limit, "offset": offset,
            }),
            Self::Get { id } => serde_json::json!({ "action": "get", "id": id }),
            Self::ByNumber { .. } => {
                serde_json::json!({ "action": "by_number", "number": "[redacted]" })
            }
            Self::Create { .. } => {
                serde_json::json!({ "action": "create", "contact": "[redacted]" })
            }
            Self::Update { id, .. } => {
                serde_json::json!({ "action": "update", "id": id, "contact": "[redacted]" })
            }
            Self::Delete { id } => serde_json::json!({ "action": "delete", "id": id }),
            Self::MaybeOne => serde_json::json!({ "action": "maybe_one" }),
            Self::AnswerMaybeOne { one, other, same } => serde_json::json!({
                "action": "answer_maybe_one", "one": one, "other": other, "same": same,
            }),
            Self::BookStatus => serde_json::json!({ "action": "book_status" }),
            Self::TakeBookOver => serde_json::json!({ "action": "take_book_over" }),
            Self::PutBookBack => serde_json::json!({ "action": "put_book_back" }),
            Self::AnswerBookGone { deleted } => {
                serde_json::json!({ "action": "answer_book_gone", "deleted": deleted })
            }
        }
    }
}

/// What a contact says. `Debug` tells counts only.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactDetails {
    /// Empty for a contact saved with a number or an address only.
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phones: Vec<ContactPhone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emails: Vec<ContactEmail>,
    /// Other names the person goes by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// What Apps' services know the person by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handles: Vec<ContactHandle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// The sha256 of the photo, a person asset (`ReadPersonAsset`, `WritePersonAsset`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    /// The person's own card; the one named last is it.
    #[serde(default)]
    pub is_me: bool,
}

impl fmt::Debug for ContactDetails {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ContactDetails")
            .field("phones", &self.phones.len())
            .field("emails", &self.emails.len())
            .finish_non_exhaustive()
    }
}

/// An identifier of a service, such as a messenger's.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactHandle {
    pub namespace: String,
    pub value: String,
}

impl fmt::Debug for ContactHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ContactHandle([REDACTED])")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonContact {
    pub id: String,
    pub details: ContactDetails,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaybeOneContact {
    pub one: PersonContact,
    pub other: PersonContact,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PersonContactsResult {
    /// The answer to `list` and `by_number`. `total` counts every match.
    List {
        contacts: Vec<PersonContact>,
        total: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_offset: Option<u32>,
    },
    /// The answer to `get`, `create`, `update` and a joining answer: the contact as it is now.
    Contact { contact: PersonContact },
    /// The answer to `delete`.
    Deleted { id: String },
    /// The answer to `maybe_one` and to an answer that keeps two apart: what is still open.
    MaybeOne { pairs: Vec<MaybeOneContact> },
    /// The answer to the commands about the phone's address book.
    Book { book: ContactBookState },
}

/// The phone's own address book beside the contacts here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContactBookState {
    /// This machine has none; contacts work here without it.
    NoAddressBook,
    /// Not taken over yet. Names of callers still come from it.
    NotTakenOver,
    TakingOver,
    /// Nothing was changed, and it is tried again. Names of callers still come from it.
    TakeOverFailed,
    /// The person put it back; it stands by itself.
    PutBack,
    /// Both are kept the same.
    TakenOver {
        since_ms: u64,
    },
    /// `gone` of the `known` contacts are not in it any more. Nothing goes on until `answer_book_gone`.
    ManyGone {
        since_ms: u64,
        known: u32,
        gone: u32,
    },
}
