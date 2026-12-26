// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! `PersonContacts`: the person's contacts, read and changed on any machine the person owns.
use crate::durable_state::person_contacts::ContactChange;
use crate::error::DaemonError;
use crate::local::{
    ContactDetails, LocalDaemonResponse, MaybeOneContact, PersonContact, PersonContactsCommand,
    PersonContactsResult, PERSON_CONTACTS_LIST_LIMIT, PERSON_CONTACTS_LIST_LIMIT_MAX,
};
use crate::person_contacts::{Details, Item, Person, ShownContacts};
use crate::runtime::command::KernelCommand;
use crate::runtime::state::address_book::ContactWriteTarget;
use crate::runtime::state::person_contacts::{
    book_missing_error, primary_contact_id, BookMissing, NamesNow, CARD_ID_PREFIX,
};
use crate::runtime::state::KernelRuntimeState;

use super::CommandRouter;

mod import;

impl CommandRouter {
    pub(super) async fn person_contacts(
        &self,
        command: &KernelCommand,
        contacts: PersonContactsCommand,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.check_person_doc_owner(command)?;
        run(&self.runtime_state, contacts)
            .await
            .map(|contacts| LocalDaemonResponse::PersonContacts { contacts })
    }
}

async fn run(
    state: &KernelRuntimeState,
    command: PersonContactsCommand,
) -> Result<PersonContactsResult, DaemonError> {
    match command {
        PersonContactsCommand::List {
            query,
            limit,
            offset,
        } => {
            let limit = limit.unwrap_or(PERSON_CONTACTS_LIST_LIMIT);
            if !(1..=PERSON_CONTACTS_LIST_LIMIT_MAX).contains(&limit) {
                return Err(refusal(
                    "contacts_limit_invalid",
                    "A list holds 1 to 2000 contacts. Send a limit in that range; next_offset leads to the rest.",
                ));
            }
            let query = query.as_deref().unwrap_or_default();
            let names = read_names(state).await?;
            let found = names.contacts.matching(query);
            if let Some(missing) = names.missing {
                if query.trim().is_empty() || found.is_empty() {
                    return Err(book_missing(missing));
                }
            }
            Ok(page(
                &found,
                usize::from(limit),
                offset.unwrap_or(0) as usize,
            ))
        }
        PersonContactsCommand::Get { id } => {
            let names = read_names(state).await?;
            match names.contacts.with_id(&id) {
                Some(person) => Ok(contact(person)),
                None => match names.missing {
                    Some(missing) => Err(book_missing(missing)),
                    None => Err(not_found()),
                },
            }
        }
        PersonContactsCommand::ByNumber { number } => {
            let names = read_names(state).await?;
            let found = names.contacts.with_number(&number);
            if found.is_empty() {
                if let Some(missing) = names.missing {
                    return Err(book_missing(missing));
                }
            }
            Ok(page(&found, usize::MAX, 0))
        }
        PersonContactsCommand::Create { contact: details } => {
            let details = checked(details)?;
            match state.contact_write_target().await? {
                ContactWriteTarget::PhoneAddressBook(_) => Ok(PersonContactsResult::Contact {
                    contact: state.create_book_card(&details).await?,
                }),
                ContactWriteTarget::CharioxStore => {
                    let id = uuid::Uuid::new_v4().to_string();
                    let created = ContactChange::Create {
                        id: id.clone(),
                        details,
                    };
                    let shown = state.change_person_contacts(|_| Ok(vec![created]))?;
                    Ok(contact(known(&shown, &id)?))
                }
            }
        }
        PersonContactsCommand::Update { id, was, now } => {
            let now = checked(now)?;
            if !state.address_book_is_followed() {
                if let Some(uid) = id.strip_prefix(CARD_ID_PREFIX) {
                    return Ok(PersonContactsResult::Contact {
                        contact: state
                            .update_book_card(uid, was.map(Into::into), &now)
                            .await?,
                    });
                }
            }
            let shown = state.change_person_contacts(|shown| {
                let person = known(shown, &id)?;
                let was = was.unwrap_or_else(|| ContactDetails::from(&person.details));
                Ok(changes_of(person, was.into(), now))
            })?;
            Ok(contact(known(&shown, &id)?))
        }
        PersonContactsCommand::Delete { id } => {
            if !state.address_book_is_followed() {
                if let Some(uid) = id.strip_prefix(CARD_ID_PREFIX) {
                    state.delete_book_card(uid).await?;
                    return Ok(PersonContactsResult::Deleted { id });
                }
            }
            state.change_person_contacts(|shown| {
                let ids = &known(shown, &id)?.ids;
                Ok(ids
                    .iter()
                    .map(|id| ContactChange::Delete { id: id.clone() })
                    .collect())
            })?;
            Ok(PersonContactsResult::Deleted { id })
        }
        PersonContactsCommand::MaybeOne => {
            let shown = state.person_contacts()?;
            Ok(maybe_one(&shown))
        }
        PersonContactsCommand::AnswerMaybeOne { one, other, same } => {
            let shown = state.change_person_contacts(|shown| {
                let (one, other) = (known(shown, &one)?, known(shown, &other)?);
                Ok(match (one.ids[0] == other.ids[0], same) {
                    (true, _) => Vec::new(),
                    (false, true) => joined(one, other),
                    (false, false) => told_apart(one, other),
                })
            })?;
            if same {
                Ok(contact(known(&shown, &one)?))
            } else {
                Ok(maybe_one(&shown))
            }
        }
        PersonContactsCommand::PreviewImport { vcard_text, path } => {
            import::preview(state, vcard_text, path).await
        }
        PersonContactsCommand::ImportVcard { vcard_text, path } => {
            import::import(state, vcard_text, path).await
        }
        PersonContactsCommand::UndoImport { batch_id } => import::undo(state, batch_id).await,
        PersonContactsCommand::ExportVcard { ids, offset } => {
            import::export(state, ids, offset).await
        }
        PersonContactsCommand::BookStatus => book(state),
        PersonContactsCommand::TakeBookOver => {
            state.take_address_book_over().await?;
            book(state)
        }
        PersonContactsCommand::PutBookBack => {
            state.put_address_book_back().await?;
            book(state)
        }
        PersonContactsCommand::AnswerBookGone { deleted } => {
            state.answer_cards_gone(deleted).await?;
            book(state)
        }
    }
}

fn book(state: &KernelRuntimeState) -> Result<PersonContactsResult, DaemonError> {
    Ok(PersonContactsResult::Book {
        book: state.address_book_state()?,
    })
}

/// An edit of a person. One shown from several contacts becomes one contact with it, so nothing the editor took out
/// is still on another of them.
fn changes_of(person: &Person, was: Details, now: Details) -> Vec<ContactChange> {
    let (id, others) = person.ids.split_first().expect("a person has a contact");
    let mut changes = Vec::new();
    if !others.is_empty() {
        changes.extend(as_one_contact(id, others, &person.details));
    }
    changes.push(ContactChange::Write {
        id: id.clone(),
        was,
        now,
    });
    changes
}

/// Puts everything a person has on the first contact, which their ids find from now on, and deletes the others.
fn as_one_contact(id: &str, others: &[String], details: &Details) -> Vec<ContactChange> {
    let mut now = details.clone();
    now.items.extend(others.iter().cloned().map(Item::JoinedId));
    std::iter::once(ContactChange::Write {
        id: id.to_owned(),
        was: Details::default(),
        now,
    })
    .chain(
        others
            .iter()
            .map(|other| ContactChange::Delete { id: other.clone() }),
    )
    .collect()
}

/// The person said that both are one: `one` keeps its name, and the other's becomes one it also goes by.
fn joined(one: &Person, other: &Person) -> Vec<ContactChange> {
    let mut details = one.details.clone();
    let more = &other.details;
    if details.name.is_empty() {
        details.name.clone_from(&more.name);
    } else if !more.name.is_empty() && !more.name.eq_ignore_ascii_case(&details.name) {
        details.items.push(Item::Alias(more.name.clone()));
    }
    details.items.extend(more.items.iter().cloned());
    details.organization = details.organization.or_else(|| more.organization.clone());
    details.photo = details.photo.or_else(|| more.photo.clone());
    details.favorite |= more.favorite;
    details.is_me |= more.is_me;
    details.note = match (details.note.take(), more.note.clone()) {
        (Some(note), Some(other)) if note != other => Some(format!("{note}\n{other}")),
        (note, other) => note.or(other),
    };
    let others: Vec<String> = one.ids[1..].iter().chain(&other.ids).cloned().collect();
    as_one_contact(&one.ids[0], &others, &details)
}

fn told_apart(one: &Person, other: &Person) -> Vec<ContactChange> {
    one.ids
        .iter()
        .flat_map(|id| {
            other.ids.iter().map(|other| ContactChange::Write {
                id: id.clone(),
                was: Details::default(),
                now: Details {
                    items: vec![Item::NotSameAs(other.clone())],
                    ..Details::default()
                },
            })
        })
        .collect()
}

async fn read_names(state: &KernelRuntimeState) -> Result<NamesNow, DaemonError> {
    state.names_now().await.ok_or_else(|| {
        refusal(
            "contacts_unreadable",
            "The contacts could not be read right now. Try again.",
        )
    })
}

fn book_missing(missing: BookMissing) -> DaemonError {
    let (code, message) = book_missing_error(missing);
    refusal(code, message)
}

fn not_found() -> DaemonError {
    refusal(
        "contacts_not_found",
        "There is no contact with that id. Read the list again and use an id it shows.",
    )
}

fn known<'a>(shown: &'a ShownContacts, id: &str) -> Result<&'a Person, DaemonError> {
    shown.with_id(id).ok_or_else(not_found)
}

fn page(found: &[&Person], limit: usize, offset: usize) -> PersonContactsResult {
    let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
    let end = offset.saturating_add(limit).min(found.len());
    PersonContactsResult::List {
        contacts: found
            .get(offset..end)
            .unwrap_or_default()
            .iter()
            .map(|person| person_contact(person))
            .collect(),
        total: count(found.len()),
        next_offset: (end < found.len()).then(|| count(end)),
    }
}

fn contact(person: &Person) -> PersonContactsResult {
    PersonContactsResult::Contact {
        contact: person_contact(person),
    }
}

fn person_contact(person: &Person) -> PersonContact {
    PersonContact {
        id: primary_contact_id(person).to_owned(),
        details: ContactDetails::from(&person.details),
    }
}

fn maybe_one(shown: &ShownContacts) -> PersonContactsResult {
    PersonContactsResult::MaybeOne {
        pairs: shown
            .maybe_one()
            .map(|(one, other)| MaybeOneContact {
                one: person_contact(one),
                other: person_contact(other),
            })
            .collect(),
    }
}

/// A contact to save, trimmed. One nobody could find again, or an entry without its value, is refused.
fn checked(mut contact: ContactDetails) -> Result<Details, DaemonError> {
    let trim = |text: &mut String| *text = text.trim().to_owned();
    let filled = |text: Option<String>| {
        text.map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    trim(&mut contact.name);
    contact
        .phones
        .iter_mut()
        .for_each(|phone| trim(&mut phone.number));
    contact
        .emails
        .iter_mut()
        .for_each(|email| trim(&mut email.address));
    contact.aliases.iter_mut().for_each(trim);
    contact.handles.iter_mut().for_each(|handle| {
        trim(&mut handle.namespace);
        trim(&mut handle.value);
    });
    contact.note = filled(contact.note);
    contact.organization = filled(contact.organization);
    let values: Vec<&String> = contact
        .phones
        .iter()
        .map(|phone| &phone.number)
        .chain(contact.emails.iter().map(|email| &email.address))
        .chain(contact.aliases.iter())
        .chain(
            contact
                .handles
                .iter()
                .flat_map(|handle| [&handle.namespace, &handle.value]),
        )
        .collect();
    if contact.name.is_empty() && values.is_empty() {
        return Err(refusal(
            "contacts_invalid",
            "A contact needs a name, a phone number, an email address or a handle. Send at least one of them.",
        ));
    }
    if values.iter().any(|value| value.is_empty()) {
        return Err(refusal(
            "contacts_invalid",
            "An entry of the contact is empty. Fill it in or leave it out.",
        ));
    }
    let plain = |text: &str| {
        text.chars()
            .all(|character| !character.is_control() || matches!(character, '\n' | '\r' | '\t'))
    };
    let texts = [
        Some(&contact.name),
        contact.note.as_ref(),
        contact.organization.as_ref(),
    ];
    if !texts
        .into_iter()
        .flatten()
        .chain(values)
        .all(|text| plain(text))
    {
        return Err(refusal(
            "contacts_invalid",
            "A contact's text cannot hold control characters. Send it as plain text.",
        ));
    }
    if contact
        .photo
        .as_deref()
        .is_some_and(|photo| !crate::person_doc::is_sha256(photo))
    {
        return Err(refusal(
            "contacts_invalid",
            "A contact's photo is the sha256 of an uploaded file. Upload the photo first, then send its sha256.",
        ));
    }
    Ok(contact.into())
}

fn refusal(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}
