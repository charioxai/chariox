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
#[allow(
    clippy::large_enum_variant,
    reason = "One command lives per request; a box would only move the contact it carries."
)]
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
    /// changed in between stays. Without `was` the contact says afterwards what `now` says.
    Update {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        was: Option<ContactDetails>,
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
    /// What an import of this vCard 2.1, 3.0 or 4.0 text or file would do; changes nothing.
    PreviewImport {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vcard_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Adds the contacts of a vCard text or file. A card joins a contact only when both are one person for sure;
    /// `maybe_one` names the pairs in doubt.
    ImportVcard {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vcard_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Takes back one of the latest imports. What was changed since stays.
    UndoImport {
        batch_id: String,
    },
    /// All contacts, or the named ones, as vCard text.
    ExportVcard {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ids: Option<Vec<String>>,
        /// Where the part before ended: its `next_offset`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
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
    /// A read changes no contact, so it may simply run again.
    pub fn is_read(&self) -> bool {
        matches!(
            self,
            Self::List { .. }
                | Self::Get { .. }
                | Self::ByNumber { .. }
                | Self::MaybeOne
                | Self::PreviewImport { .. }
                | Self::ExportVcard { .. }
                | Self::BookStatus
        )
    }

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
            Self::PreviewImport { .. } => {
                serde_json::json!({ "action": "preview_import", "source": "[redacted]" })
            }
            Self::ImportVcard { .. } => {
                serde_json::json!({ "action": "import_vcard", "source": "[redacted]" })
            }
            Self::UndoImport { batch_id } => {
                serde_json::json!({ "action": "undo_import", "batch_id": batch_id })
            }
            Self::ExportVcard { ids, offset } => serde_json::json!({
                "action": "export_vcard", "ids_count": ids.as_ref().map(Vec::len), "offset": offset,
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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The answer to `preview_import`: every card of the file with a name, a number or an address, in its order.
    ImportPreview {
        total_in_file: u32,
        new_count: u32,
        merge_count: u32,
        unchanged_count: u32,
        skipped_count: u32,
        items: Vec<ContactImportPreviewItem>,
    },
    /// The answer to `import_vcard`; `undo_import` names it by its `batch_id`.
    Imported {
        batch_id: String,
        total_in_file: u32,
        created: u32,
        merged: u32,
        unchanged: u32,
        skipped: u32,
    },
    /// The answer to `undo_import`. `kept` contacts of the import were changed since and stay.
    ImportUndone {
        batch_id: String,
        removed: u32,
        restored: u32,
        kept: u32,
    },
    /// The answer to `export_vcard`: `count` contacts, and where the next part starts. The parts in their order are
    /// the file.
    Exported {
        vcard_text: String,
        count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_offset: Option<u32>,
    },
    /// The answer to the commands about the phone's address book.
    Book { book: ContactBookState },
}

impl fmt::Debug for PersonContactsResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, count) = match self {
            Self::List { total, .. } => ("List", *total as usize),
            Self::Contact { .. } => ("Contact", 1),
            Self::Deleted { .. } => ("Deleted", 1),
            Self::MaybeOne { pairs } => ("MaybeOne", pairs.len()),
            Self::ImportPreview { total_in_file, .. } => ("ImportPreview", *total_in_file as usize),
            Self::Imported { created, .. } => ("Imported", *created as usize),
            Self::ImportUndone { removed, .. } => ("ImportUndone", *removed as usize),
            Self::Exported { count, .. } => ("Exported", *count as usize),
            Self::Book { book } => return write!(formatter, "Book({book:?})"),
        };
        write!(formatter, "{kind}({count})")
    }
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
    /// Nothing was changed. Names of callers still come from it.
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

/// One phone number of a contact, written as the person wrote it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactPhone {
    pub number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<ContactPhoneLabel>,
}

impl fmt::Debug for ContactPhone {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ContactPhone([REDACTED])")
    }
}

/// The labels the phone's contacts app shows for a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactPhoneLabel {
    Mobile,
    Home,
    Work,
    /// Another kind of number, such as a fax.
    Other,
}

/// One email address of a contact.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactEmail {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<ContactEmailLabel>,
}

impl fmt::Debug for ContactEmail {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ContactEmail([REDACTED])")
    }
}

/// The labels the phone's contacts app shows for an email address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactEmailLabel {
    Home,
    Work,
    Other,
}

/// What importing one vCard entry would do to the address book.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactImportAction {
    Create,
    Merge,
    Unchanged,
}

/// One non-skipped contact in a vCard import preview. `Debug` tells the action, target id and counts only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactImportPreviewItem {
    pub action: ContactImportAction,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_name: Option<String>,
    pub phones: Vec<ContactPhone>,
    pub emails: Vec<ContactEmail>,
    pub has_photo: bool,
}

impl fmt::Debug for ContactImportPreviewItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ContactImportPreviewItem")
            .field("action", &self.action)
            .field("existing_id", &self.existing_id)
            .field("phones", &self.phones.len())
            .field("emails", &self.emails.len())
            .field("has_photo", &self.has_photo)
            .finish_non_exhaustive()
    }
}
