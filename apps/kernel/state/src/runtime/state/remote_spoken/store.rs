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

pub(super) fn reserve(
    db: &mut Connection,
    who: &Binding,
    start: &Start,
    root: &str,
) -> Result<Receipt> {
    let hash =
        Sha256::digest(serde_json::to_vec(start).map_err(|_| rusqlite::Error::InvalidQuery)?);
    let tx = db.transaction()?;
    tx.execute_batch(SCHEMA)?;
    let fresh = tx.execute(
        "INSERT INTO spoken_requests(owner,phone,home,request,hash,root,guarded,accepted)
        VALUES(?1,?2,?3,?4,?5,?6,?7,0) ON CONFLICT(owner,phone,home,request) DO NOTHING",
        params![
            who.owner,
            who.phone,
            who.home,
            start.request_id,
            &hash[..],
            root,
            start.requires_phone_pin
        ],
    )? == 1;
    let receipt = tx.query_row(
        "SELECT root,accepted FROM spoken_requests
         WHERE owner=?1 AND phone=?2 AND home=?3 AND request=?4 AND hash=?5",
        params![who.owner, who.phone, who.home, start.request_id, &hash[..]],
        |r| {
            Ok(Receipt {
                root: r.get(0)?,
                fresh,
                accepted: r.get(1)?,
            })
        },
    )?;
    if fresh && start.requires_phone_pin {
        tx.execute(
            "INSERT INTO spoken_origins(prompt,root) VALUES(?1,?1)",
            [root],
        )?;
    }
    tx.commit()?;
    Ok(receipt)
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

pub(super) fn inherit(db: &mut Connection, parents: &[&str], children: &[&str]) -> Result<()> {
    let tx = db.transaction()?;
    if let Some(root) = origin(&tx, parents)? {
        for id in children {
            match guard(&tx, id)? {
                Some(other) if other != root => return Err(rusqlite::Error::InvalidQuery),
                Some(_) => {}
                None => {
                    tx.execute(
                        "INSERT INTO spoken_origins(prompt,root) VALUES(?1,?2)",
                        params![id, root],
                    )?;
                }
            }
        }
    }
    tx.commit()
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS spoken_requests (
    owner TEXT NOT NULL, phone TEXT NOT NULL, home TEXT NOT NULL, request TEXT NOT NULL,
    hash BLOB NOT NULL, root TEXT NOT NULL UNIQUE, guarded INTEGER NOT NULL, accepted INTEGER NOT NULL,
    PRIMARY KEY(owner,phone,home,request)
);
CREATE TABLE IF NOT EXISTS spoken_origins(prompt TEXT PRIMARY KEY,root TEXT NOT NULL);
";
