//! The private copy of the phone's address book, made before the first take-over, and the steps that put the address
//! book back as the copy has it.
use super::vcard::{is_same_card, read_photo_file, Card};
use super::{BookStep, CardNow, ContactRecord};
use crate::durable_state::person_contacts::BookCard;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct StoredCard {
    uid: String,
    card: String,
    /// The photo in base64 when it is in a file of the address book's, which deletes the file with the card's photo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    photo: Option<String>,
}

/// Larger than a photo any app saves; also one that is too large for the contacts here is in the copy.
const MAX_KEPT_PHOTO_BYTES: usize = 64 * 1024 * 1024;
const BASE64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// A card of the copy with the photo that was in a file.
pub(crate) struct KeptCard {
    pub(crate) uid: String,
    pub(crate) card: String,
    photo: Option<Vec<u8>>,
}

impl KeptCard {
    /// The card as the address book takes it: with its photo on it.
    fn whole(&self) -> String {
        let Some(photo) = &self.photo else {
            return self.card.clone();
        };
        let mut card = Card::parse(&self.card);
        card.set_photo(Some(photo));
        card.to_text()
    }
}

/// Writes the copy whole and durably, or not at all; one that is there is never written over. A copy of the same cards,
/// left by a try that was stopped, serves again.
pub(crate) fn keep(directory: &Path, name: &str, cards: &[CardNow]) -> std::io::Result<PathBuf> {
    crate::private_directory::create(directory)?;
    let stored: Vec<StoredCard> = cards
        .iter()
        .map(|card| {
            // A photo whose file is gone is on no card any more; one that cannot be read stops the take-over.
            let photo = Card::parse(&card.card)
                .photo_file()
                .map(|file| match read_photo_file(&file, MAX_KEPT_PHOTO_BYTES) {
                    Ok(bytes) => Ok(Some(BASE64.encode(bytes))),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(error),
                })
                .transpose()?
                .flatten();
            Ok(StoredCard {
                uid: card.uid.clone(),
                card: card.card.clone(),
                photo,
            })
        })
        .collect::<std::io::Result<_>>()?;
    let mut same = None;
    for file in std::fs::read_dir(directory)? {
        let file = file?.path();
        match file.extension().and_then(|end| end.to_str()) {
            // What a stop left half written holds contacts and is of no use.
            Some("part") => std::fs::remove_file(file)?,
            Some("json") if read_stored(&file).is_ok_and(|cards| cards == stored) => {
                same = Some(file);
            }
            _ => {}
        }
    }
    if let Some(same) = same {
        std::fs::File::open(directory)?.sync_all()?;
        return Ok(same);
    }
    let path = directory.join(format!("{name}.json"));
    if path.exists() {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
    }
    let writing = directory.join(format!("{name}.part"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&writing)?;
    file.write_all(&serde_json::to_vec(&stored)?)?;
    file.sync_all()?;
    std::fs::rename(&writing, &path)?;
    std::fs::File::open(directory)?.sync_all()?;
    // Read back, so that a take-over never starts on a copy that does not hold every card.
    if read_stored(&path)? != stored {
        return Err(std::io::Error::other(
            "the copy does not read as it was written",
        ));
    }
    Ok(path)
}

pub(crate) fn read(path: &Path) -> std::io::Result<Vec<KeptCard>> {
    let damaged = |_| std::io::Error::other(DAMAGED);
    read_stored(path)?
        .into_iter()
        .map(|card| {
            Ok(KeptCard {
                uid: card.uid,
                card: card.card,
                photo: card
                    .photo
                    .map(|photo| BASE64.decode(photo))
                    .transpose()
                    .map_err(damaged)?,
            })
        })
        .collect()
}

const DAMAGED: &str = "the copy of the address book is damaged";

fn read_stored(path: &Path) -> std::io::Result<Vec<StoredCard>> {
    let mut text = Vec::new();
    std::fs::File::open(path)?.read_to_end(&mut text)?;
    // The reader's own message could quote a card.
    serde_json::from_slice(&text).map_err(|_| std::io::Error::other(DAMAGED))
}

/// The cards of the copy that are contacts here, as they are put back. A later take-over knows by them who is who,
/// however much either side changed since.
pub(crate) fn links_back(
    copy: &[KeptCard],
    agreed: &[BookCard],
    records: &BTreeMap<String, ContactRecord>,
) -> Vec<BookCard> {
    let contacts: BTreeMap<&str, &str> = agreed
        .iter()
        .map(|card| (card.uid.as_str(), card.contact_id.as_str()))
        .collect();
    copy.iter()
        .filter_map(|card| {
            let contact_id = *contacts.get(card.uid.as_str())?;
            let contact = records
                .get(contact_id)
                .filter(|record| !record.is_deleted())?;
            // A contact without a photo may never have had the card's, and the card must keep it then.
            let photo = contact
                .details()
                .photo
                .and_then(|_| Card::parse(&card.whole()).photo_bytes())
                .map(|photo| super::book_cards::sha256_of(&photo));
            Some(BookCard {
                uid: card.uid.clone(),
                contact_id: contact_id.to_owned(),
                card: card.card.clone(),
                photo,
            })
        })
        .collect()
}

/// What makes the address book hold the copy's cards and no others. A card that is gone gets a new uid from the
/// address book; everything else in it is as it was.
pub(crate) fn steps_back(copy: &[KeptCard], now: &[CardNow]) -> Vec<BookStep> {
    let mut left: BTreeMap<&str, &str> = now
        .iter()
        .map(|card| (card.uid.as_str(), card.card.as_str()))
        .collect();
    let mut steps = Vec::new();
    for card in copy {
        match left.remove(card.uid.as_str()) {
            Some(held) if is_same_card(held, &card.card) => {}
            Some(held) => steps.push(BookStep::Change {
                uid: card.uid.clone(),
                contact_id: String::new(),
                before: held.to_owned(),
                card: card.whole(),
                photo: None,
            }),
            None => steps.push(BookStep::Add {
                contact_id: String::new(),
                card: card.whole(),
                photo: None,
            }),
        }
    }
    steps.extend(left.into_iter().map(|(uid, held)| BookStep::Remove {
        uid: uid.to_owned(),
        before: held.to_owned(),
    }));
    steps
}
