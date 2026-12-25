//! vCard files into the contacts and out of them.
use std::collections::HashMap;
use std::path::PathBuf;

use tokio::io::AsyncReadExt as _;

use super::{known, refusal};
use crate::error::DaemonError;
use crate::local::{
    ContactDetails, ContactImportAction, ContactImportPreviewItem, PersonContactsResult,
};
use crate::person_contacts::import::{plan, read, CardBecomes, ImportPlan, ImportedCard};
use crate::person_contacts::{BookCards, ContactRecord, ShownContacts};
use crate::runtime::state::address_book::ContactWriteTarget;
use crate::runtime::state::person_contacts::{records_of_cards, SavedImportUndo};
use crate::runtime::state::KernelRuntimeState;

/// The largest file, and text, one import reads.
const MAX_IMPORT_BYTES: u64 = 16 * 1024 * 1024;
/// An export answers in parts of about this size, so an address book with photos fits in its messages.
const EXPORT_PART_BYTES: usize = 8 * 1024 * 1024;

pub(super) async fn preview(
    state: &KernelRuntimeState,
    vcard_text: Option<String>,
    path: Option<String>,
) -> Result<PersonContactsResult, DaemonError> {
    let text = load(vcard_text, path).await?;
    let target = state.contact_write_target().await?;
    let book_cards = match target {
        ContactWriteTarget::PhoneAddressBook => Some(state.book_cards_for_write().await?),
        ContactWriteTarget::CharioxStore => None,
    };
    let state = state.clone();
    in_background(move || {
        let (cards, skipped) = read(&text);
        let planned = match book_cards {
            Some(book_cards) => {
                let records: Vec<ContactRecord> = records_of_cards(&book_cards).collect();
                let shown = ShownContacts::new(&records, 0);
                plan(shown.people(), &cards, String::new)
            }
            None => {
                let shown = state.person_contacts()?;
                plan(shown.people(), &cards, String::new)
            }
        };
        let counts = Counts::new(&planned, skipped);
        Ok(PersonContactsResult::ImportPreview {
            total_in_file: counts.total,
            new_count: counts.new,
            merge_count: counts.more,
            unchanged_count: counts.nothing,
            skipped_count: counts.skipped,
            items: planned
                .cards
                .into_iter()
                .zip(cards)
                .map(|(planned, card)| {
                    let has_photo = card.photo.is_some();
                    let details = ContactDetails::from(&card.details);
                    ContactImportPreviewItem {
                        action: match planned.becomes {
                            CardBecomes::New => ContactImportAction::Create,
                            CardBecomes::More => ContactImportAction::Merge,
                            CardBecomes::Nothing => ContactImportAction::Unchanged,
                        },
                        name: details.name,
                        existing_id: planned.id,
                        existing_name: planned.name,
                        phones: details.phones,
                        emails: details.emails,
                        has_photo,
                    }
                })
                .collect(),
        })
    })
    .await
}

pub(super) async fn import(
    state: &KernelRuntimeState,
    vcard_text: Option<String>,
    path: Option<String>,
) -> Result<PersonContactsResult, DaemonError> {
    let text = load(vcard_text, path).await?;
    match state.contact_write_target().await? {
        ContactWriteTarget::PhoneAddressBook => {
            let book_cards = state.book_cards_for_write().await?;
            let (book_cards, planned, photos, skipped) = in_background(move || {
                let (mut cards, skipped) = read(&text);
                let mut photos = HashMap::new();
                for card in &mut cards {
                    if let (Some(sha), Some(bytes)) = (&card.details.photo, card.photo.take()) {
                        photos.insert(sha.clone(), bytes);
                    }
                }
                let records: Vec<ContactRecord> = records_of_cards(&book_cards).collect();
                let shown = ShownContacts::new(&records, 0);
                let planned = plan(shown.people(), &cards, || uuid::Uuid::new_v4().to_string());
                Ok((book_cards, planned, photos, skipped))
            })
            .await?;
            let counts = Counts::new(&planned, skipped);
            let undo = state
                .apply_book_import(&book_cards, planned.changes, &photos)
                .await?;
            Ok(PersonContactsResult::Imported {
                batch_id: state.remember_contact_import(SavedImportUndo::PhoneBook(undo)),
                total_in_file: counts.total,
                created: counts.new,
                merged: counts.more,
                unchanged: counts.nothing,
                skipped: counts.skipped,
            })
        }
        ContactWriteTarget::CharioxStore => {
            let state = state.clone();
            in_background(move || {
                let (mut cards, skipped) = read(&text);
                keep_photos(&state, &mut cards)?;
                let mut planned = None;
                state.change_person_contacts(|shown| {
                    let mut plan =
                        plan(shown.people(), &cards, || uuid::Uuid::new_v4().to_string());
                    let changes = std::mem::take(&mut plan.changes);
                    planned = Some(plan);
                    Ok(changes)
                })?;
                let planned = planned.expect("the change was planned");
                let counts = Counts::new(&planned, skipped);
                Ok(PersonContactsResult::Imported {
                    batch_id: state.remember_contact_import(SavedImportUndo::Chariox(planned.undo)),
                    total_in_file: counts.total,
                    created: counts.new,
                    merged: counts.more,
                    unchanged: counts.nothing,
                    skipped: counts.skipped,
                })
            })
            .await
        }
    }
}

/// Before a contact names them. Nothing is imported when they find no room.
fn keep_photos(state: &KernelRuntimeState, cards: &mut [ImportedCard]) -> Result<(), DaemonError> {
    let assets = state.person_assets();
    for card in cards {
        if let (Some(sha256), Some(photo)) = (&card.details.photo, card.photo.take()) {
            assets.store_validated_batch(&[(sha256.clone(), photo)])?;
        }
    }
    Ok(())
}

pub(super) async fn undo(
    state: &KernelRuntimeState,
    batch_id: String,
) -> Result<PersonContactsResult, DaemonError> {
    let (removed, restored, kept) = state
        .undo_contact_import(&batch_id)
        .await?
        .ok_or_else(|| {
            refusal(
                "contacts_import_not_found",
                "That import cannot be undone any more: it was undone already, it is too long ago, or Chariox was restarted since.",
            )
        })?;
    Ok(PersonContactsResult::ImportUndone {
        batch_id,
        removed: count(removed),
        restored: count(restored),
        kept: count(kept),
    })
}

pub(super) async fn export(
    state: &KernelRuntimeState,
    ids: Option<Vec<String>>,
    offset: Option<u32>,
) -> Result<PersonContactsResult, DaemonError> {
    let names = super::read_names(state).await?;
    if let Some(missing) = names.missing {
        let missing_any = match &ids {
            None => true,
            Some(ids) => ids.iter().any(|id| names.contacts.with_id(id).is_none()),
        };
        if missing_any {
            return Err(super::book_missing(missing));
        }
    }
    let state = state.clone();
    in_background(move || {
        let shown = names.contacts;
        let people = match &ids {
            None => shown.people().iter().collect(),
            Some(ids) => ids
                .iter()
                .map(|id| known(&shown, id))
                .collect::<Result<Vec<_>, _>>()?,
        };
        let photo = |sha256: &str| state.contact_photo(sha256);
        let cards = BookCards(&photo);
        let from = offset.unwrap_or(0) as usize;
        let mut vcard_text = String::new();
        let mut exported = 0;
        for person in people.iter().skip(from) {
            if vcard_text.len() >= EXPORT_PART_BYTES {
                break;
            }
            vcard_text.push_str(&cards.exported(&person.details));
            vcard_text.push_str("\r\n");
            exported += 1;
        }
        let end = from + exported;
        Ok(PersonContactsResult::Exported {
            vcard_text,
            count: count(exported),
            next_offset: (end < people.len()).then(|| count(end)),
        })
    })
    .await
}

struct Counts {
    total: u32,
    new: u32,
    more: u32,
    nothing: u32,
    skipped: u32,
}

impl Counts {
    fn new(plan: &ImportPlan, skipped: usize) -> Self {
        let of = |becomes| {
            let cards = plan.cards.iter();
            count(cards.filter(|card| card.becomes == becomes).count())
        };
        Self {
            total: count(plan.cards.len() + skipped),
            new: of(CardBecomes::New),
            more: of(CardBecomes::More),
            nothing: of(CardBecomes::Nothing),
            skipped: count(skipped),
        }
    }
}

fn count(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// A large file takes a while, and other requests go on meanwhile.
async fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
) -> Result<T, DaemonError> {
    tokio::task::spawn_blocking(work).await.map_err(|_| {
        refusal(
            "contacts_unavailable",
            "The contacts could not be read or changed. Try again.",
        )
    })?
}

async fn load(vcard_text: Option<String>, path: Option<String>) -> Result<String, DaemonError> {
    let invalid = |message| refusal("contacts_invalid", message);
    let too_large = || {
        invalid("A vCard file can have at most 16 MiB. Split it into smaller files and try again.")
    };
    let path = match (vcard_text, path) {
        (Some(text), None) if text.len() as u64 > MAX_IMPORT_BYTES => return Err(too_large()),
        (Some(text), None) => return Ok(text),
        (None, Some(path)) => path.trim().to_owned(),
        _ => {
            return Err(invalid(
                "Send either vcard_text or path to import contacts.",
            ))
        }
    };
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err(invalid("Send a valid path to a .vcf file."));
    }
    let failed = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            invalid("That vCard file does not exist. Check the path and try again.")
        }
        _ => refusal(
            "contacts_unavailable",
            "That vCard file could not be read. Check its permissions and try again.",
        ),
    };
    let path = PathBuf::from(path);
    if !tokio::fs::metadata(&path).await.map_err(failed)?.is_file() {
        return Err(invalid(
            "That path is not a regular file. Send the path to a .vcf file.",
        ));
    }
    let file = tokio::fs::File::open(&path).await.map_err(failed)?;
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(failed)?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(too_large());
    }
    // Old vCard 2.1 files are in Latin-1.
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|error| error.into_bytes().into_iter().map(char::from).collect()))
}
