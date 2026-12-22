//! The private copy of the phone's address book, made before the first take-over, and the steps that put the address
//! book back as the copy has it.
use super::{BookStep, CardNow};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
struct StoredCard {
    uid: String,
    card: String,
}

/// Writes the copy whole and durably, or not at all; one that is there is never written over.
pub(crate) fn keep(directory: &Path, name: &str, cards: &[CardNow]) -> std::io::Result<PathBuf> {
    crate::private_directory::create(directory)?;
    let path = directory.join(format!("{name}.json"));
    if path.exists() {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
    }
    let stored: Vec<StoredCard> = cards
        .iter()
        .map(|card| StoredCard {
            uid: card.uid.clone(),
            card: card.card.clone(),
        })
        .collect();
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
    let same = read(&path)?
        .iter()
        .map(|card| (&card.uid, &card.card))
        .eq(cards.iter().map(|card| (&card.uid, &card.card)));
    if !same {
        return Err(std::io::Error::other(
            "the copy does not read as it was written",
        ));
    }
    Ok(path)
}

pub(crate) fn read(path: &Path) -> std::io::Result<Vec<CardNow>> {
    let mut text = Vec::new();
    std::fs::File::open(path)?.read_to_end(&mut text)?;
    // The reader's own message could quote a card.
    let stored: Vec<StoredCard> = serde_json::from_slice(&text)
        .map_err(|_| std::io::Error::other("the copy of the address book is damaged"))?;
    Ok(stored
        .into_iter()
        .map(|card| CardNow {
            uid: card.uid,
            card: card.card,
        })
        .collect())
}

/// What makes the address book hold the copy's cards and no others. A card that is gone gets a new uid from the
/// address book; everything else in it is as it was.
pub(crate) fn steps_back(copy: &[CardNow], now: &[CardNow]) -> Vec<BookStep> {
    let mut left: BTreeMap<&str, &str> = now
        .iter()
        .map(|card| (card.uid.as_str(), card.card.as_str()))
        .collect();
    let mut steps = Vec::new();
    for card in copy {
        match left.remove(card.uid.as_str()) {
            Some(held) if held == card.card => {}
            Some(held) => steps.push(BookStep::Change {
                uid: card.uid.clone(),
                contact_id: String::new(),
                before: held.to_owned(),
                card: card.card.clone(),
            }),
            None => steps.push(BookStep::Add {
                contact_id: String::new(),
                card: card.card.clone(),
            }),
        }
    }
    steps.extend(left.into_iter().map(|(uid, held)| BookStep::Remove {
        uid: uid.to_owned(),
        before: held.to_owned(),
    }));
    steps
}
