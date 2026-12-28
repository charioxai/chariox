// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Keep the receipt and restriction longer than the Room history. Never retry an ambiguous submission.
use super::{Binding, Start};
use rusqlite::{params, Connection, OptionalExtension, Result};
use sha2::{Digest, Sha256};

pub(super) struct Receipt {
    pub root: String,
    pub fresh: bool,
    pub accepted: bool,
}

pub(super) struct ReserveInput {
    who: Binding,
    request_id: String,
    hash: [u8; 32],
    root: String,
    requires_phone_pin: bool,
}

impl ReserveInput {
    pub(super) fn new(who: Binding, start: &Start, root: &str) -> Result<Self> {
        let hash: [u8; 32] =
            Sha256::digest(serde_json::to_vec(start).map_err(|_| rusqlite::Error::InvalidQuery)?)
                .into();
        Ok(Self {
            who,
            request_id: start.request_id.clone(),
            hash,
            root: root.to_owned(),
            requires_phone_pin: start.requires_phone_pin,
        })
    }
}

pub(super) fn reserve_owned(db: &mut Connection, input: &ReserveInput) -> Result<Receipt> {
    let tx = db.transaction()?;
    tx.execute_batch(SCHEMA)?;
    let fresh = tx.execute(
        "INSERT INTO spoken_requests(owner,phone,home,request,hash,root,guarded,accepted)
        VALUES(?1,?2,?3,?4,?5,?6,?7,0) ON CONFLICT(owner,phone,home,request) DO NOTHING",
        params![
            input.who.owner,
            input.who.phone,
            input.who.home,
            input.request_id,
            &input.hash[..],
            input.root,
            input.requires_phone_pin
        ],
    )? == 1;
    let receipt = tx.query_row(
        "SELECT root,accepted FROM spoken_requests
         WHERE owner=?1 AND phone=?2 AND home=?3 AND request=?4 AND hash=?5",
        params![
            input.who.owner,
            input.who.phone,
            input.who.home,
            input.request_id,
            &input.hash[..]
        ],
        |r| {
            Ok(Receipt {
                root: r.get(0)?,
                fresh,
                accepted: r.get(1)?,
            })
        },
    )?;
    if fresh && input.requires_phone_pin {
        tx.execute(
            "INSERT INTO spoken_origins(prompt,root) VALUES(?1,?1)",
            [&input.root],
        )?;
    }
    tx.commit()?;
    Ok(receipt)
}

#[cfg(test)]
pub(super) fn reserve(
    db: &mut Connection,
    who: &Binding,
    start: &Start,
    root: &str,
) -> Result<Receipt> {
    reserve_owned(db, &ReserveInput::new(who.clone(), start, root)?)
}

pub(super) fn accepted(db: &Connection, root: &str) -> Result<()> {
    db.execute(
        "UPDATE spoken_requests SET accepted=1 WHERE root=?1",
        [root],
    )?;
    Ok(())
}

pub(super) fn installed(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='spoken_origins')",
        [],
        |row| row.get(0),
    )
}

pub(super) fn guard(db: &Connection, prompt: &str) -> Result<Option<String>> {
    db.query_row(
        "SELECT root FROM spoken_origins WHERE prompt=?1",
        [prompt],
        |r| r.get(0),
    )
    .optional()
}

pub(super) fn origin(db: &Connection, parents: &[&str]) -> Result<Option<String>> {
    let mut origin = None;
    for id in parents {
        if let Some(root) = guard(db, id)? {
            if origin.as_ref().is_some_and(|prior| prior != &root) {
                return Err(rusqlite::Error::InvalidQuery);
            }
            origin = Some(root);
        }
    }
    Ok(origin)
}

fn bind(db: &Connection, root: &str, id: &str) -> Result<()> {
    match guard(db, id)? {
        Some(other) if other != root => return Err(rusqlite::Error::InvalidQuery),
        Some(_) => {}
        None => {
            db.execute(
                "INSERT INTO spoken_origins(prompt,root) VALUES(?1,?2)",
                params![id, root],
            )?;
        }
    }
    Ok(())
}

pub(super) fn inherit(db: &mut Connection, parents: &[&str], children: &[&str]) -> Result<()> {
    let tx = db.transaction()?;
    if let Some(root) = origin(&tx, parents)? {
        for id in children {
            bind(&tx, &root, id)?;
        }
    }
    tx.commit()
}

/// Always bind the new prompt. Only steer an active turn if its origin is compatible.
pub(super) fn bind_message(
    db: &mut Connection,
    sender: &str,
    prompt: &str,
    active: Option<&str>,
) -> Result<bool> {
    let tx = db.transaction()?;
    let Some(root) = guard(&tx, sender)? else {
        return Ok(true);
    };
    bind(&tx, &root, prompt)?;
    let mut compatible = true;
    if let Some(id) = active {
        match guard(&tx, id)? {
            Some(other) => compatible = other == root,
            None => bind(&tx, &root, id)?,
        }
    }
    tx.commit()?;
    Ok(compatible)
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS spoken_requests (
    owner TEXT NOT NULL, phone TEXT NOT NULL, home TEXT NOT NULL, request TEXT NOT NULL,
    hash BLOB NOT NULL, root TEXT NOT NULL UNIQUE, guarded INTEGER NOT NULL, accepted INTEGER NOT NULL,
    PRIMARY KEY(owner,phone,home,request)
);
CREATE TABLE IF NOT EXISTS spoken_origins(prompt TEXT PRIMARY KEY,root TEXT NOT NULL);
";
