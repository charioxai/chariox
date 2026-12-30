// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11, A09: sanitized source and rebuildable room-scoped FTS.
//! No raw-history backfill. Only the runtime projection can create public rows.
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};

fn read_u64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(index)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
}

// Version 1 may contain MCP records admitted without their private server
// identity; version 2 indexed streamed deltas and allowed unknown tools. The
// Version 3 could misclassify worker MCP calls using colliding local run IDs.
// The existing version fence removes those projections on upgrade.
// Versions 5 and 6 retire internal assessment turns and kernel instruction
// echoes (6 adds owner-resume), preserving unrelated sanitized source rather
// than rebuilding from raw data.
pub const PUBLIC_HISTORY_VERSION: u32 = 6;
// Internal projection input only; never serialized into operational events.
pub const PUBLIC_HISTORY_BATCH_REFS: &str = "_public_history_batch_refs";
pub type PublicHistoryProjector =
    dyn Fn(&HistoryEvent) -> Option<PublicHistoryDocument> + Send + Sync;

#[derive(Default)]
pub struct ProjectorSlot(
    pub Mutex<Option<Arc<PublicHistoryProjector>>>,
    Mutex<Option<Arc<PublicHistoryBoundary>>>,
);
type PublicHistoryBoundary = dyn Fn(&HistoryEvent) -> usize + Send + Sync;
impl ProjectorSlot {
    fn boundary_bytes(&self, event: &HistoryEvent) -> usize {
        self.1
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .map_or(usize::MAX, |boundary| boundary(event))
    }
    pub fn project(&self, event: &HistoryEvent) -> Option<PublicHistoryDocument> {
        let projector = self.0.lock().ok()?.clone()?;
        projector(event)
    }
}
impl std::fmt::Debug for ProjectorSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PublicHistoryProjector")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicHistoryDocument {
    pub event_ref: String,
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub owner_user_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub kind: HistoryEventKind,
    pub turn_id: Option<String>,
    pub text: String,
    pub truncated: bool,
}

const PUBLIC_HISTORY_PAGE_CHARS: usize = 64 * 1024;

impl PublicHistoryDocument {
    /// Keeps the first page. The whole message is in `history_events`; a second full copy here
    /// would be rewritten with every piece of a streamed answer. Never clears the mark: a
    /// message stored without its rest says so on each page that is read from it.
    fn keep_first_page(&mut self) -> bool {
        let Some((end, _)) = self.text.char_indices().nth(PUBLIC_HISTORY_PAGE_CHARS) else {
            return false;
        };
        self.text.truncate(end);
        self.truncated = true;
        true
    }

    /// Take one page in Unicode characters after protection has covered the entire message.
    pub fn take_page(&mut self, offset: usize) -> Option<usize> {
        let start = self
            .text
            .char_indices()
            .nth(offset)
            .map_or(self.text.len(), |(i, _)| i);
        self.text.drain(..start);
        let more = self.keep_first_page();
        self.text.shrink_to_fit();
        more.then(|| offset + PUBLIC_HISTORY_PAGE_CHARS)
    }

    fn preview(mut self) -> Self {
        let _ = self.take_page(0);
        self
    }
}

#[derive(Default)]
pub struct PublicHistoryTurn {
    pub prompt_id: Option<String>,
    pub events: Vec<PublicHistoryDocument>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicHistoryCoverage {
    pub index_version: u32,
    pub redaction_version: u32,
    pub indexed_events: u64,
    pub excluded_events: u64,
    pub through_sequence: u64,
    pub complete: bool,
    pub rebuilding: bool,
    pub rebuild_cursor: u64,
    pub retention_gap_events: u64,
    pub truncated_events: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PublicHistoryHit {
    pub event_ref: String,
    pub sequence: u64,
    pub agent_id: String,
    pub kind: String,
    pub snippet: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PublicHistorySearchResult {
    pub hits: Vec<PublicHistoryHit>,
    pub next_cursor: Option<String>,
    pub coverage: PublicHistoryCoverage,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    binding: String,
    revision: u64,
    through: u64,
    offset: u32,
}

fn invalid_search() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "history.public",
        message: "Invalid history query, reference or stale cursor".into(),
    }
}

impl OperationalHistoryStore {
    pub fn set_public_history_projector(&self, projector: Arc<PublicHistoryProjector>) {
        *self
            .public_history_projector
            .0
            .lock()
            .expect("public history projector lock") = Some(projector);
    }

    pub fn set_public_history_boundary(&self, boundary: Arc<PublicHistoryBoundary>) {
        *self
            .public_history_projector
            .1
            .lock()
            .expect("public history boundary lock") = Some(boundary);
    }

    pub fn lock_public_history(&self) -> Result<MutexGuard<'_, ()>, DaemonError> {
        self.public_history_lock
            .lock()
            .map_err(|_| invalid_search())
    }

    // MP-08 / MP-10 / MP-11: caller holds the projection fence and has drained
    // pending writes. Evaluate only sanitized messages, outside SQLite locks.
    pub fn retain_public_history_locked(
        &self,
        room: Option<&str>,
        candidates: Option<&[zeroize::Zeroizing<String>]>,
        retain: &dyn Fn(&PublicHistoryDocument) -> bool,
    ) -> Result<(), DaemonError> {
        // Search serialized variants (including escaped field names/values)
        // before deserialization. Unknown registry state scans conservatively.
        let mut query = String::from("SELECT sequence,document_json FROM public_history WHERE (?1 IS NULL OR session_id=?1) AND sequence>?2");
        if let Some(candidates) = candidates {
            query.push_str(" AND (");
            for index in 0..candidates.len() {
                if index > 0 {
                    query.push_str(" OR ");
                }
                query.push_str(&format!("instr(document_json,?{})>0", index + 3));
            }
            if candidates.is_empty() {
                query.push('0');
            }
            query.push(')');
        }
        query.push_str(" ORDER BY sequence LIMIT 128");
        let mut through = -1_i64;
        let mut changed = false;
        loop {
            let rows = {
                let connection = self.lock_read_connection(room)?;
                let mut values: Vec<rusqlite::types::Value> = vec![
                    room.map_or(rusqlite::types::Value::Null, |room| room.to_owned().into()),
                    through.into(),
                ];
                if let Some(candidates) = candidates {
                    values.extend(
                        candidates
                            .iter()
                            .map(|value| rusqlite::types::Value::Text(value.to_string())),
                    );
                }
                let mut statement = connection.prepare(&query).map_err(public_error)?;
                let rows = statement
                    .query_map(rusqlite::params_from_iter(values.iter()), |row| {
                        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                    })
                    .map_err(public_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(public_error)?;
                rows
            };
            let Some((last, _)) = rows.last() else {
                break;
            };
            through = *last;
            let removed: Vec<_> = rows
                .into_iter()
                .filter_map(|(sequence, json)| {
                    serde_json::from_str(&json)
                        .ok()
                        .filter(retain)
                        .is_none()
                        .then_some(sequence)
                })
                .collect();
            if removed.is_empty() {
                continue;
            }
            changed = true;
            let mut connection = self.connection.lock().map_err(|_| invalid_search())?;
            let tx = connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(public_error)?;
            for sequence in removed {
                tx.execute(
                    "INSERT INTO public_history_revision(session_id,revision)
                    SELECT session_id,1 FROM public_history WHERE sequence=?1
                    ON CONFLICT(session_id) DO UPDATE SET revision=revision+1",
                    [sequence],
                )
                .map_err(public_error)?;
                tx.execute("DELETE FROM public_history WHERE sequence=?1", [sequence])
                    .map_err(public_error)?;
            }
            tx.commit().map_err(public_error)?;
        }
        if changed {
            let connection = self.connection.lock().map_err(|_| invalid_search())?;
            checkpoint_public_history(&connection, room);
        }
        Ok(())
    }

    /// Hands the searchable history of `rooms` from `old` to `new`. It lives in its own
    /// file, so it follows the owner after the kernel's records did; an interrupted
    /// pass leaves its rows under `old` for the next start.
    pub fn enroll_public_history_owner(
        &self,
        old: &str,
        new: &str,
        rooms: &std::collections::BTreeSet<String>,
    ) -> Result<(), DaemonError> {
        let _projection = self.lock_public_history()?;
        self.flush_public_history_appends_locked()?;
        let mut connection = self.connection.lock().map_err(|_| invalid_search())?;
        let tx = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(public_error)?;
        let found = {
            let mut rooms = tx
                .prepare("SELECT DISTINCT session_id FROM public_history WHERE owner_user_id=?1")
                .map_err(public_error)?;
            let found = rooms
                .query_map([old], |row| row.get::<_, String>(0))
                .map_err(public_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(public_error)?;
            found
        };
        let moving: Vec<_> = found.iter().filter(|room| rooms.contains(*room)).collect();
        if moving.is_empty() {
            return Ok(());
        }
        for room in moving {
            tx.execute(
                "UPDATE public_history SET owner_user_id=?1,
                    document_json=json_set(document_json,'$.owner_user_id',?1)
                 WHERE owner_user_id=?2 AND session_id=?3",
                params![new, old, room],
            )
            .map_err(public_error)?;
            tx.execute(
                "INSERT INTO public_history_revision(session_id,revision) VALUES(?1,1)
                 ON CONFLICT(session_id) DO UPDATE SET revision=revision+1",
                [room],
            )
            .map_err(public_error)?;
        }
        tx.commit().map_err(public_error)?;
        drop(connection);
        self.rows_rewritten();
        Ok(())
    }

    // Caller holds the public projection lock through the observation mutation.
    // This also fences in-flight appends before changing secret provenance.
    pub fn invalidate_public_history_locked(&self, room: Option<&str>) -> Result<(), DaemonError> {
        self.flush_public_history_appends_locked()?;
        let mut connection = self.connection.lock().map_err(|_| invalid_search())?;
        let tx = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(public_error)?;
        tx.execute(
            "DELETE FROM public_history WHERE (?1 IS NULL OR session_id=?1)",
            [room],
        )
        .map_err(public_error)?;
        tx.execute(
            "INSERT INTO public_history_revision(session_id,revision) SELECT DISTINCT session_id,1 FROM history_events WHERE session_id IS NOT NULL AND (?1 IS NULL OR session_id=?1)
            ON CONFLICT(session_id) DO UPDATE SET revision=revision+1",
            [room],
        )
        .map_err(public_error)?;
        tx.commit().map_err(public_error)?;
        // SQLite + FTS secure-delete erase obsolete tokens; truncate the WAL too.
        // The deletion is committed: an active reader only delays truncation
        // until a later checkpoint, so it must not fail the protected mutation.
        checkpoint_public_history(&connection, room);
        Ok(())
    }

    pub fn search_public_history_locked(
        &self,
        owner: &str,
        room: &str,
        agent: Option<&str>,
        query: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<PublicHistorySearchResult, DaemonError> {
        if query.len() > 1024 || query.trim().is_empty() || owner.is_empty() || room.is_empty() {
            return Err(invalid_search());
        }
        // Literal token search, never user-supplied FTS operators/column selectors.
        let terms: Vec<_> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect();
        if terms.is_empty() || terms.len() > 32 {
            return Err(invalid_search());
        }
        if self.is_session_purging(room)
            || agent.is_some_and(|agent_id| self.is_agent_purging(agent_id))
        {
            if cursor.is_some() {
                return Err(invalid_search());
            }
            return Ok(PublicHistorySearchResult {
                hits: Vec::new(),
                next_cursor: None,
                coverage: PublicHistoryCoverage {
                    index_version: PUBLIC_HISTORY_VERSION,
                    redaction_version: PUBLIC_HISTORY_VERSION,
                    indexed_events: 0,
                    excluded_events: 0,
                    through_sequence: 0,
                    complete: true,
                    rebuilding: false,
                    rebuild_cursor: 0,
                    retention_gap_events: 0,
                    truncated_events: 0,
                },
            });
        }
        let expression = terms
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(" AND ");
        let binding = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(owner, room, agent, query)).map_err(|_| invalid_search())?
            )
        );
        self.advance_public_history_rebuild_locked(256)?;
        let connection = self.lock_read_connection(Some(room))?;
        let revision = public_revision(&connection, room)?.saturating_add(
            self.count_pending_events_matching(|event| event.session_id.as_deref() == Some(room)),
        );
        let mut coverage = coverage(&connection, owner, room)?;
        let pending_docs = if self.has_pending_events() {
            self.project_pending_public_documents(owner, room, agent)
        } else {
            Vec::new()
        };
        if !pending_docs.is_empty() {
            for doc in &pending_docs {
                coverage.through_sequence = coverage.through_sequence.max(doc.sequence);
            }
            coverage.indexed_events = coverage
                .indexed_events
                .saturating_add(pending_docs.len() as u64);
        }
        let (through, offset) = if let Some(cursor) = cursor {
            if cursor.len() > 2048 {
                return Err(invalid_search());
            }
            let decoded: Cursor = serde_json::from_slice(
                &URL_SAFE_NO_PAD
                    .decode(cursor)
                    .map_err(|_| invalid_search())?,
            )
            .map_err(|_| invalid_search())?;
            if decoded.binding != binding
                || decoded.revision != revision
                || decoded.offset > 100_000
                || decoded.through > coverage.through_sequence
            {
                return Err(invalid_search());
            }
            (decoded.through, decoded.offset)
        } else {
            (coverage.through_sequence, 0)
        };
        let limit = limit.clamp(1, 50);
        let pending_hits: Vec<PublicHistoryHit> = if pending_docs.is_empty() {
            Vec::new()
        } else {
            let mut seen_pending = std::collections::HashSet::new();
            let mut matched: Vec<PublicHistoryHit> = pending_docs
                .iter()
                .filter(|doc| {
                    doc.sequence <= through
                        && document_matches_terms(&doc.text, &terms)
                        && seen_pending.insert(doc.event_ref.clone())
                })
                .map(|doc| PublicHistoryHit {
                    event_ref: doc.event_ref.clone(),
                    sequence: doc.sequence,
                    agent_id: doc.agent_id.clone(),
                    kind: super::history_event_kind_key(doc.kind).to_string(),
                    snippet: doc.text.chars().take(512).collect(),
                })
                .collect();
            matched.sort_by_key(|a| std::cmp::Reverse(a.sequence));
            matched
        };
        // Scope is joined INSIDE the query, before limit/snippets. Chronological
        // ranking avoids BM25 corpus statistics from other rooms. No global count.
        // When matching pending hits exist, merge and deduplicate before applying
        // the cursor offset so pages neither repeat pending rows nor skip persisted rows.
        let (sql_limit, sql_offset) = if pending_hits.is_empty() {
            (limit as i64 + 1, offset)
        } else {
            let merged_window = (offset as usize)
                .saturating_add(limit)
                .saturating_add(1)
                .saturating_add(pending_hits.len());
            (merged_window as i64, 0)
        };
        let mut statement = connection.prepare(
            "SELECT p.event_ref,p.sequence,p.agent_id,p.kind,snippet(public_history_fts,0,'','',' … ',32)
             FROM public_history_fts JOIN public_history p ON p.sequence=public_history_fts.rowid
             JOIN history_events h ON h.event_id=p.event_ref AND h.sequence=p.sequence
             WHERE public_history_fts MATCH ?1 AND p.owner_user_id=?2 AND p.session_id=?3
               AND (?4 IS NULL OR p.agent_id=?4) AND p.sequence<=?5
             ORDER BY p.sequence DESC LIMIT ?6 OFFSET ?7"
        ).map_err(public_error)?;
        let mut hits = statement
            .query_map(
                params![
                    expression,
                    owner,
                    room,
                    agent,
                    through as i64,
                    sql_limit,
                    sql_offset
                ],
                |r| {
                    Ok(PublicHistoryHit {
                        event_ref: r.get(0)?,
                        sequence: read_u64(r, 1)?,
                        agent_id: r.get(2)?,
                        kind: r.get(3)?,
                        snippet: r.get::<_, String>(4)?.chars().take(512).collect(),
                    })
                },
            )
            .map_err(public_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(public_error)?;
        if !pending_hits.is_empty() {
            let mut seen: std::collections::HashSet<String> =
                hits.iter().map(|hit| hit.event_ref.clone()).collect();
            for hit in pending_hits {
                if seen.insert(hit.event_ref.clone()) {
                    hits.push(hit);
                }
            }
            hits.sort_by_key(|a| std::cmp::Reverse(a.sequence));
            hits = hits
                .into_iter()
                .skip(offset as usize)
                .take(limit + 1)
                .collect();
        }
        let next_cursor = if hits.len() > limit && (cursor.is_some() || !coverage.rebuilding) {
            hits.truncate(limit);
            Some(
                URL_SAFE_NO_PAD.encode(
                    serde_json::to_vec(&Cursor {
                        binding,
                        revision,
                        through,
                        offset: offset + limit as u32,
                    })
                    .map_err(|_| invalid_search())?,
                ),
            )
        } else {
            None
        };
        hits.truncate(limit);
        Ok(PublicHistorySearchResult {
            hits,
            next_cursor,
            coverage,
        })
    }

    pub fn public_history_revision_locked(&self, room: &str) -> Result<u64, DaemonError> {
        if self.is_session_purging(room) {
            return Ok(0);
        }
        let connection = self.lock_read_connection(Some(room))?;
        Ok(public_revision(&connection, room)?.saturating_add(
            self.count_pending_events_matching(|event| event.session_id.as_deref() == Some(room)),
        ))
    }

    pub fn read_public_history_locked(
        &self,
        owner: &str,
        room: &str,
        event_ref: &str,
    ) -> Result<Option<PublicHistoryDocument>, DaemonError> {
        Ok(self
            .read_public_message_locked(owner, room, event_ref)?
            .map(PublicHistoryDocument::preview))
    }

    pub fn read_public_message_locked(
        &self,
        owner: &str,
        room: &str,
        event_ref: &str,
    ) -> Result<Option<PublicHistoryDocument>, DaemonError> {
        if event_ref.len() > 256 || owner.is_empty() || room.is_empty() {
            return Err(invalid_search());
        }
        if self.is_session_purging(room) {
            return Ok(None);
        }
        let connection = self.lock_read_connection(Some(room))?;
        let mut message = read_public_document(&connection, owner, room, event_ref)?;
        if message.is_none() && self.has_pending_events() {
            message = self
                .project_pending_public_documents(owner, room, None)
                .into_iter()
                .find(|doc| doc.event_ref == event_ref);
        }
        if message
            .as_ref()
            .is_some_and(|document| self.is_agent_purging(&document.agent_id))
        {
            return Ok(None);
        }
        // Kernels before v0.1.3 was released stored some messages whole, and marked those too.
        if let Some(whole) = message.as_mut().filter(|message| {
            message
                .text
                .char_indices()
                .nth(PUBLIC_HISTORY_PAGE_CHARS)
                .is_some()
        }) {
            whole.truncated = false;
        }
        Ok(message)
    }

    pub fn public_history_turn_locked(
        &self,
        owner: &str,
        room: &str,
        agent: &str,
        turn_ref: Option<&str>,
        turns_back: usize,
        limit: usize,
    ) -> Result<PublicHistoryTurn, DaemonError> {
        let offset = if turn_ref.is_some() {
            0
        } else {
            i64::try_from(turns_back).map_err(|_| invalid_search())?
        };
        if self.is_session_purging(room) || self.is_agent_purging(agent) {
            return Ok(PublicHistoryTurn::default());
        }
        let connection = self.lock_read_connection(Some(room))?;
        // A failed inbox turn can have no public document. Count its settlement
        // once alongside visible prompts, without projecting any raw event text.
        // Unattributed provider diagnostics are not separate user turns.
        let mut statement = connection.prepare(
            "WITH docs AS (
                SELECT p.event_ref,p.sequence,h.turn_id AS native_id,
                       COALESCE(h.prompt_id,json_extract(p.document_json,'$.turn_id')) AS logical_id
                FROM public_history p JOIN history_events h ON h.event_id=p.event_ref AND h.sequence=p.sequence
                WHERE p.owner_user_id=?1 AND p.session_id=?2 AND p.agent_id=?3
                  AND (p.kind!='provider_error' OR h.prompt_id IS NOT NULL OR json_extract(p.document_json,'$.turn_id') IS NOT NULL)
             ), candidates AS (
                SELECT logical_id,native_id,sequence FROM docs
                UNION ALL
                SELECT h.prompt_id,h.turn_id,h.sequence FROM history_events h
                WHERE h.session_id=?2 AND h.agent_id=?3 AND h.kind='provider_status'
                  AND h.prompt_id IS NOT NULL AND h.prompt_id NOT GLOB 'goal-check-*'
                  AND json_extract(h.event_json,'$.metadata.prompt_origin') IS NOT 'completion_check'
                  AND json_extract(h.event_json,'$.metadata.prompt_settled_at_ms') IS NOT NULL
                  AND json_extract(h.event_json,'$.metadata.turn_outcome.kind') NOT IN ('completed','answered_in_turn','cancelled')
                  AND COALESCE(json_extract(h.event_json,'$.metadata.visibility'),'') NOT IN ('private','protected','hidden')
                  AND NOT EXISTS (
                     SELECT 1 FROM json_each(h.event_json,'$.metadata')
                     WHERE key IN ('private','protected','hidden','provider_login','handoff_input','legacy_history_import')
                       AND type='true'
                  )
             ), selected_turn AS (
                SELECT logical_id AS selected_id FROM candidates
                WHERE ?4 IS NULL OR logical_id=?4 OR native_id=?4
                GROUP BY logical_id ORDER BY max(sequence) DESC LIMIT 1 OFFSET ?5
             )
             SELECT t.selected_id,p.document_json FROM selected_turn t
             LEFT JOIN docs d ON d.logical_id IS t.selected_id
             LEFT JOIN public_history p ON p.event_ref=d.event_ref AND p.sequence=d.sequence
             ORDER BY d.sequence DESC LIMIT ?6"
        ).map_err(public_error)?;
        let mut rows = statement
            .query(params![
                owner,
                room,
                agent,
                turn_ref,
                offset,
                limit.clamp(1, 200) as i64
            ])
            .map_err(public_error)?;
        let mut turn = PublicHistoryTurn::default();
        while let Some(row) = rows.next().map_err(public_error)? {
            turn.prompt_id = row.get(0).map_err(public_error)?;
            if let Some(json) = row.get::<_, Option<String>>(1).map_err(public_error)? {
                turn.events
                    .push(public_document(&json, turn.prompt_id.clone())?.preview());
            }
        }
        if self.has_pending_events() {
            let pending_docs =
                self.project_pending_public_documents_with_events(owner, room, Some(agent));
            if !pending_docs.is_empty() {
                let pending_by_turn: Vec<(Option<String>, Option<String>, PublicHistoryDocument)> =
                    pending_docs
                        .into_iter()
                        .map(|(event, doc)| {
                            let logical_id = event.prompt_id.or_else(|| doc.turn_id.clone());
                            let native_id = event.turn_id;
                            (logical_id, native_id, doc)
                        })
                        .collect();
                let target_id = if let Some(ref_id) = turn_ref {
                    turn.prompt_id.clone().or_else(|| {
                        pending_by_turn
                            .iter()
                            .rev()
                            .find(|(logical, native, _)| {
                                logical.as_deref() == Some(ref_id)
                                    || native.as_deref() == Some(ref_id)
                            })
                            .and_then(|(logical, _, _)| logical.clone())
                    })
                } else if turns_back == 0 {
                    let db_max_seq = turn.events.iter().map(|e| e.sequence).max().unwrap_or(0);
                    let newest_pending = pending_by_turn.iter().max_by_key(|(_, _, d)| d.sequence);
                    if let Some((logical, _, _)) =
                        newest_pending.filter(|(_, _, d)| d.sequence > db_max_seq)
                    {
                        if logical != &turn.prompt_id {
                            turn.prompt_id = logical.clone();
                            turn.events.clear();
                        }
                        turn.prompt_id.clone()
                    } else {
                        turn.prompt_id.clone()
                    }
                } else {
                    turn.prompt_id.clone()
                };
                if target_id.is_some() || turn_ref.is_none() {
                    let mut seen: std::collections::HashSet<String> =
                        turn.events.iter().map(|e| e.event_ref.clone()).collect();
                    for (logical, _, mut doc) in pending_by_turn {
                        if logical == target_id && seen.insert(doc.event_ref.clone()) {
                            if doc.turn_id.is_none() {
                                doc.turn_id = target_id.clone();
                            }
                            turn.events.push(doc.preview());
                        }
                    }
                    turn.prompt_id = target_id;
                    turn.events.sort_by_key(|a| std::cmp::Reverse(a.sequence));
                    turn.events.truncate(limit.clamp(1, 200));
                }
            }
        }
        Ok(turn)
    }

    fn project_pending_public_documents(
        &self,
        owner: &str,
        room: &str,
        agent: Option<&str>,
    ) -> Vec<PublicHistoryDocument> {
        self.project_pending_public_documents_with_events(owner, room, agent)
            .into_iter()
            .map(|(_, doc)| doc)
            .collect()
    }

    fn project_pending_public_documents_with_events(
        &self,
        owner: &str,
        room: &str,
        agent: Option<&str>,
    ) -> Vec<(HistoryEvent, PublicHistoryDocument)> {
        let pending = self.pending_events_matching(|event| {
            event.session_id.as_deref() == Some(room)
                && agent.is_none_or(|agent_id| event.agent_id.as_deref() == Some(agent_id))
        });
        if pending.is_empty() {
            return Vec::new();
        }
        let mut docs = Vec::new();
        for event in pending {
            if let Some(doc) = self.public_history_projector.project(&event) {
                if doc.owner_user_id == owner
                    && doc.session_id == room
                    && !self.is_agent_purging(&doc.agent_id)
                {
                    docs.push((event, doc));
                }
            }
        }
        docs
    }

    /// Start/resume a bounded rebuild from sanitized source, never raw rows.
    #[cfg(any(test, feature = "test-support"))]
    pub fn begin_public_history_rebuild(&self) -> Result<(), DaemonError> {
        let _guard = self.lock_public_history()?;
        let mut connection = self.connection.lock().map_err(|_| invalid_search())?;
        let tx = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(public_error)?;
        tx.execute_batch("INSERT INTO public_history_fts(public_history_fts) VALUES('delete-all'); UPDATE public_history_build SET cursor=0,complete=0,epoch=epoch+1;").map_err(public_error)?;
        tx.commit().map_err(public_error)
    }

    pub fn advance_public_history_rebuild_locked(&self, limit: usize) -> Result<(), DaemonError> {
        // Fast read-only check: avoid taking a write lock when the index is already complete,
        // so searches never stall or fail while another process holds `operational.db`.
        {
            let reader = self.lock_read_connection(None)?;
            let complete: bool = reader
                .query_row("SELECT complete FROM public_history_build", [], |r| {
                    r.get(0)
                })
                .map_err(public_error)?;
            if complete {
                return Ok(());
            }
        }
        let mut connection = self.connection.lock().map_err(|_| invalid_search())?;
        let tx = match connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        {
            Ok(tx) => tx,
            Err(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
                return Ok(());
            }
            Err(error) => return Err(public_error(error)),
        };
        let (cursor, complete): (u64, bool) = tx
            .query_row(
                "SELECT cursor,complete FROM public_history_build",
                [],
                |r| Ok((read_u64(r, 0)?, r.get(1)?)),
            )
            .map_err(public_error)?;
        if complete {
            return Ok(());
        }
        let mut statement=tx.prepare("SELECT sequence,text FROM public_history WHERE sequence>?1 ORDER BY sequence LIMIT ?2").map_err(public_error)?;
        let rows = statement
            .query_map(
                params![cursor as i64, (limit.clamp(1, 1000) + 1) as i64],
                |r| Ok((read_u64(r, 0)?, r.get::<_, String>(1)?)),
            )
            .map_err(public_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(public_error)?;
        drop(statement);
        let finished = rows.len() <= limit.clamp(1, 1000);
        let mut through = cursor;
        for (seq, text) in rows.into_iter().take(limit.clamp(1, 1000)) {
            tx.execute(
                "INSERT INTO public_history_fts(rowid,text) VALUES(?1,?2)",
                params![seq as i64, text],
            )
            .map_err(public_error)?;
            through = seq;
        }
        tx.execute(
            "UPDATE public_history_build SET cursor=?1,complete=?2",
            params![through as i64, finished],
        )
        .map_err(public_error)?;
        tx.commit().map_err(public_error)
    }
}

fn document_matches_terms(text: &str, terms: &[&str]) -> bool {
    let tokens: std::collections::HashSet<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect();
    terms
        .iter()
        .all(|term| tokens.contains(&term.to_lowercase()))
}

fn checkpoint_public_history(connection: &Connection, room: Option<&str>) {
    if connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        r.get::<_, i64>(0)
    }) != Ok(0)
    {
        crate::logging::warn_with_fields(
            "daemon.history",
            "MP-08/MP-10/MP-11: committed public history deletion; WAL truncation deferred",
            serde_json::json!({ "room": room }),
        );
    }
}

// MP-08 / MP-10 / MP-11: any projected event resolves to its sanitized message.
// Raw history contributes only the canonical prompt identity, never content.
fn read_public_document(
    connection: &Connection,
    owner: &str,
    room: &str,
    reference: &str,
) -> Result<Option<PublicHistoryDocument>, DaemonError> {
    connection
        .query_row(
            "SELECT p.document_json,h.prompt_id FROM public_history_member m
             JOIN public_history p ON p.sequence=m.sequence
             JOIN history_events h ON h.event_id=p.event_ref AND h.sequence=p.sequence
             WHERE m.event_ref=?3 AND p.owner_user_id=?1 AND p.session_id=?2",
            params![owner, room, reference],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()
        .map_err(public_error)?
        .map(|(json, prompt)| public_document(&json, prompt))
        .transpose()
}

fn public_document(
    json: &str,
    prompt: Option<String>,
) -> Result<PublicHistoryDocument, DaemonError> {
    let mut document: PublicHistoryDocument =
        serde_json::from_str(json).map_err(|_| invalid_search())?;
    document.turn_id = prompt.or(document.turn_id);
    Ok(document)
}

fn public_error(error: rusqlite::Error) -> DaemonError {
    operational_history_error("public history index", error)
}

fn public_revision(connection: &Connection, room: &str) -> Result<u64, DaemonError> {
    connection.query_row("SELECT COALESCE((SELECT revision FROM public_history_revision WHERE session_id=?1),0)+(SELECT epoch FROM public_history_build)", [room], |r| read_u64(r,0)).map_err(public_error)
}

fn coverage(
    connection: &Connection,
    owner: &str,
    room: &str,
) -> Result<PublicHistoryCoverage, DaemonError> {
    let (build_cursor, globally_finished): (u64, bool) = connection
        .query_row(
            "SELECT cursor,complete FROM public_history_build",
            [],
            |r| Ok((read_u64(r, 0)?, r.get(1)?)),
        )
        .map_err(public_error)?;
    // Build bookkeeping is global internally; expose only this authorized room's
    // progress/counts, never another room's cursor or remaining document count.
    let (indexed_events, through_sequence, rebuild_cursor, pending): (u64,u64,u64,u64) = connection.query_row(
        "SELECT COALESCE(sum(CASE WHEN ?3 OR sequence<=?4 THEN 1 ELSE 0 END),0),COALESCE(max(sequence),0),COALESCE(max(CASE WHEN ?3 OR sequence<=?4 THEN sequence ELSE 0 END),0),COALESCE(sum(CASE WHEN NOT ?3 AND sequence>?4 THEN 1 ELSE 0 END),0) FROM public_history WHERE owner_user_id=?1 AND session_id=?2",
        params![owner,room,globally_finished,build_cursor as i64],|r|Ok((read_u64(r,0)?,read_u64(r,1)?,read_u64(r,2)?,read_u64(r,3)?))).map_err(public_error)?;
    let finished = pending == 0;
    let excluded_events: u64=connection.query_row("SELECT count(*) FROM history_events h WHERE h.session_id=?1
        AND h.kind IN ('user_prompt','provider_output','provider_tool','provider_error')
        AND NOT EXISTS(SELECT 1 FROM public_history_member m JOIN public_history p ON p.sequence=m.sequence
            WHERE m.event_ref=h.event_id AND p.owner_user_id=?2)",params![room,owner],|r|read_u64(r,0)).map_err(public_error)?;
    let retention_gap_events:u64=connection.query_row("SELECT COALESCE((SELECT deleted_events FROM public_history_retention WHERE session_id=?1),0)",[room],|r|read_u64(r,0)).map_err(public_error)?;
    let truncated_events:u64=connection.query_row("SELECT count(*) FROM public_history WHERE owner_user_id=?1 AND session_id=?2 AND json_extract(document_json,'$.truncated')=1",params![owner,room],|r|read_u64(r,0)).map_err(public_error)?;
    Ok(PublicHistoryCoverage {
        index_version: PUBLIC_HISTORY_VERSION,
        redaction_version: PUBLIC_HISTORY_VERSION,
        indexed_events,
        excluded_events,
        through_sequence,
        complete: excluded_events == 0
            && finished
            && retention_gap_events == 0
            && truncated_events == 0,
        rebuilding: !finished,
        rebuild_cursor,
        retention_gap_events,
        truncated_events,
    })
}

// MP-08 / MP-10 / MP-11: coalesce only events with identical admission
// metadata and stream identity. Raw events stay separate in operational history;
// public membership and the first retained reference remain stable.
fn same_public_stream(a: &HistoryEvent, b: &HistoryEvent) -> bool {
    a.kind == HistoryEventKind::ProviderOutput
        && b.kind == a.kind
        && a.public_history_owner_user_id == b.public_history_owner_user_id
        && a.session_id.is_some()
        && a.session_id == b.session_id
        && a.agent_id.is_some()
        && a.agent_id == b.agent_id
        && a.provider_run_id.is_some()
        && a.provider_run_id == b.provider_run_id
        && a.prompt_id.as_ref().or(a.turn_id.as_ref()).is_some()
        && a.prompt_id == b.prompt_id
        && a.turn_id == b.turn_id
        && history_event_merge_key(a).is_some()
        && a.metadata == b.metadata
        && a.provider == b.provider
        && a.model == b.model
        && a.content.is_some()
        && b.content.is_some()
        && a.content_ref == b.content_ref
        && a.role == b.role
        && a.workflow_id == b.workflow_id
        && a.workflow_run_id == b.workflow_run_id
        && a.workflow_node_id == b.workflow_node_id
}

pub fn write_public_batch(
    connection: &Connection,
    events: &[&HistoryEvent],
    projector: &ProjectorSlot,
) -> Result<(), rusqlite::Error> {
    let mut groups: Vec<(HistoryEvent, Vec<&HistoryEvent>)> = Vec::new();
    let mut streams = BTreeMap::<_, Vec<usize>>::new();
    for event in events {
        let key = (event.kind == HistoryEventKind::ProviderOutput)
            .then(|| {
                Some((
                    event.public_history_owner_user_id.as_deref()?,
                    event.session_id.as_deref()?,
                    event.agent_id.as_deref()?,
                    event.provider_run_id.as_deref()?,
                    event.prompt_id.as_deref().or(event.turn_id.as_deref())?,
                    history_event_merge_key(event)?,
                ))
            })
            .flatten();
        let existing = key.and_then(|key| streams.get(&key)).and_then(|indices| {
            indices
                .iter()
                .copied()
                .find(|&index| same_public_stream(&groups[index].0, event))
        });
        if let Some(index) = existing {
            let (joined, members) = &mut groups[index];
            joined
                .content
                .as_mut()
                .expect("stream content")
                .push_str(event.content.as_deref().unwrap_or_default());
            joined.timestamp_ms = joined.timestamp_ms.min(event.timestamp_ms);
            members.push(event);
        } else {
            if let Some(key) = key {
                streams.entry(key).or_default().push(groups.len());
            }
            groups.push(((*event).clone(), vec![event]));
        }
    }
    for (mut event, members) in groups {
        if members.len() > 1 {
            event.metadata.insert(
                PUBLIC_HISTORY_BATCH_REFS.into(),
                serde_json::json!(members
                    .iter()
                    .map(|member| &member.event_id)
                    .collect::<Vec<_>>()),
            );
        }
        write_public_document(connection, &event, projector)?;
        for member in members.iter().skip(1) {
            connection.execute(
                "INSERT OR REPLACE INTO public_history_member(event_ref,sequence)
                 SELECT ?1,sequence FROM public_history_member WHERE event_ref=?2",
                params![member.event_id, event.event_id],
            )?;
        }
    }
    Ok(())
}

pub fn write_public_document(
    connection: &Connection,
    event: &HistoryEvent,
    projector: &ProjectorSlot,
) -> Result<(), rusqlite::Error> {
    // Empty output carries no public text and must not erase a retained message.
    if event.kind == HistoryEventKind::ProviderOutput
        && event.content.as_deref().is_none_or(str::is_empty)
    {
        return Ok(());
    }
    connection.execute(
        "DELETE FROM public_history WHERE event_ref=?1
         OR sequence IN (SELECT sequence FROM public_history_member WHERE event_ref=?1)",
        [&event.event_id],
    )?;
    let existing = match (
        event.kind, event.public_history_owner_user_id.as_deref(),
        event.session_id.as_deref(), event.agent_id.as_deref(),
        history_event_merge_key(event), event.provider_run_id.as_deref(),
        event.prompt_id.as_deref().or(event.turn_id.as_deref()),
    ) {
        (HistoryEventKind::ProviderOutput, Some(owner), Some(room), Some(agent), Some(key), Some(run), Some(turn)) => connection
            .query_row(
                "SELECT p.sequence,p.document_json FROM public_history p
                 JOIN history_events h ON h.event_id=p.event_ref AND h.sequence=p.sequence
                 WHERE p.owner_user_id=?1 AND p.session_id=?2 AND p.agent_id=?3 AND p.kind='provider_output'
                   AND h.session_id=?2 AND h.agent_id=?3
                   AND h.provider_run_id=?4 AND h.merge_key=?5
                   AND COALESCE(h.prompt_id,json_extract(p.document_json,'$.turn_id'))=?6",
                params![owner, room, agent, run, key, turn],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            ).optional()?,
        _ => None,
    };
    let encode = |doc: &PublicHistoryDocument| {
        serde_json::to_string(doc).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
    };
    let sequence = if let Some((sequence, json)) = existing {
        let mut message: PublicHistoryDocument = serde_json::from_str(&json).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })?;
        // Only a suffix can form a new secret with these deltas. The prefix
        // already passed this registry epoch; mutations drain/fence the writer.
        let bytes = projector.boundary_bytes(event);
        let mut boundary = message.text.len().saturating_sub(bytes);
        while !message.text.is_char_boundary(boundary) {
            boundary = boundary.saturating_sub(1);
        }
        let mut joined = event.clone();
        joined.content = Some(format!(
            "{}{}",
            &message.text[boundary..],
            event.content.as_deref().unwrap_or_default()
        ));
        let Some(projected) = projector.project(&joined) else {
            connection.execute("DELETE FROM public_history WHERE sequence=?1", [sequence])?;
            return Ok(());
        };
        // Scope fields are immutable authority, even under custom projectors.
        if projected.owner_user_id != message.owner_user_id
            || projected.session_id != message.session_id
            || projected.agent_id != message.agent_id
            || projected.kind != message.kind
        {
            return Ok(());
        }
        message.text.truncate(boundary);
        message.text.push_str(&projected.text);
        message.truncated |= projected.truncated;
        message.keep_first_page();
        connection.execute(
            "UPDATE public_history SET text=?2,document_json=?3 WHERE sequence=?1",
            params![sequence, message.text, encode(&message)?],
        )?;
        sequence
    } else {
        let Some(mut doc) = projector.project(event) else {
            return Ok(());
        };
        doc.keep_first_page();
        connection.execute("INSERT INTO public_history(sequence,event_ref,owner_user_id,session_id,agent_id,kind,text,document_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![doc.sequence as i64,doc.event_ref,doc.owner_user_id,doc.session_id,doc.agent_id,history_event_kind_key(doc.kind),doc.text,encode(&doc)?])?;
        doc.sequence as i64
    };
    connection.execute(
        "INSERT OR REPLACE INTO public_history_member(event_ref,sequence) VALUES(?1,?2)",
        params![event.event_id, sequence],
    )?;
    Ok(())
}

// Only current sanitized history results may enter optional client tool traces.
// Other native tools keep their ordinary output; no text-pattern filtering.
pub fn is_private_history_tool_record(bytes: &[u8]) -> bool {
    let Ok(record) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return false;
    };
    let canonical = record
        .get("tool")
        .and_then(|v| v.as_str())
        .and_then(|name| {
            crate::transport::runtime_tools::canonical_meta_tool_name(name).or_else(|| {
                name.strip_prefix("chariox_")
                    .and_then(crate::transport::runtime_tools::canonical_meta_tool_name)
            })
        });
    if !matches!(
        canonical,
        Some(
            crate::transport::runtime_tools::META_TURN_OVERVIEW_TOOL
                | crate::transport::runtime_tools::META_HISTORY_SEARCH_TOOL
                | crate::transport::runtime_tools::META_TURN_BLOB_TOOL
        )
    ) {
        return false;
    }
    let version = record
        .get("output")
        .and_then(|v| v.as_str())
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|result| {
            let content = result.get("structuredContent")?;
            let version =
                if canonical == Some(crate::transport::runtime_tools::META_HISTORY_SEARCH_TOOL) {
                    content.get("coverage")?.get("redaction_version")?
                } else {
                    content.get("redaction_version")?
                };
            version.as_u64()
        });
    version.is_none_or(|version| version != u64::from(PUBLIC_HISTORY_VERSION))
}

pub fn is_internal_protocol_event(event: &HistoryEvent) -> bool {
    event.is_completion_check_turn()
        || event.is_internal_prompt_echo()
        || event.is_internal_dispatch_diagnostic()
}

// MP-08 / MP-10 / MP-11: remove only inadmissible old public rows. Operational
// history is used for provenance, never to backfill or rewrite public content.
fn retire_internal_public_history(connection: &Connection) -> Result<(), DaemonError> {
    let mut through = -1_i64;
    loop {
        let rows = {
            let mut statement = connection
                .prepare(
                    "SELECT p.sequence,h.event_json FROM public_history p
                 JOIN history_events h ON h.event_id=p.event_ref AND h.sequence=p.sequence
                 WHERE p.sequence>?1 ORDER BY p.sequence LIMIT 16",
                )
                .map_err(public_error)?;
            let rows = statement
                .query_map([through], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(public_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(public_error)?;
            rows
        };
        let Some((last, _)) = rows.last() else { break };
        through = *last;
        let tx = rusqlite::Transaction::new_unchecked(
            connection,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(public_error)?;
        for (sequence, json) in rows {
            let event: HistoryEvent = serde_json::from_str(&json).map_err(|_| invalid_search())?;
            if is_internal_protocol_event(&event) {
                tx.execute(
                    "INSERT INTO public_history_revision(session_id,revision)
                    SELECT session_id,1 FROM public_history WHERE sequence=?1
                    ON CONFLICT(session_id) DO UPDATE SET revision=revision+1",
                    [sequence],
                )
                .map_err(public_error)?;
                tx.execute("DELETE FROM public_history WHERE sequence=?1", [sequence])
                    .map_err(public_error)?;
            }
        }
        tx.commit().map_err(public_error)?;
    }
    checkpoint_public_history(connection, None);
    Ok(())
}

pub fn initialize_public_history(connection: &Connection) -> Result<(), DaemonError> {
    let index_existed: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='public_history_fts')",
        [], |r| r.get(0),
    ).map_err(public_error)?;
    connection
        .execute_batch("PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY;")
        .map_err(public_error)?;
    let tx =
        rusqlite::Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)
            .map_err(public_error)?;
    tx.execute_batch(include_str!("public_history.sql"))
        .map_err(public_error)?;
    tx.commit().map_err(public_error)?;
    if !index_existed {
        // A recreated derived index resumes from the existing sanitized source.
        // Persist the reset before admitting writes/searches; raw history is never
        // a recovery source, and new appends follow the bounded rebuild cursor.
        connection
            .execute_batch("UPDATE public_history_build SET cursor=0,complete=0,epoch=epoch+1;")
            .map_err(public_error)?;
    }
    let version: u32 = connection
        .query_row("SELECT version FROM public_history_version", [], |r| {
            r.get(0)
        })
        .map_err(public_error)?;
    if version != PUBLIC_HISTORY_VERSION {
        let retire_only = matches!(version, 4 | 5);
        if retire_only {
            retire_internal_public_history(connection)?;
        }
        // Earlier versions lack trustworthy provenance. Never repopulate them
        // from raw history; versions 4 and 5 need only the internal-turn retirement.
        let tx = rusqlite::Transaction::new_unchecked(
            connection,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(public_error)?;
        if !retire_only {
            tx.execute_batch("DELETE FROM public_history; DELETE FROM public_history_member; UPDATE public_history_revision SET revision=revision+1; UPDATE public_history_build SET cursor=0,complete=0,epoch=epoch+1;").map_err(public_error)?;
        }
        tx.execute(
            "UPDATE public_history_version SET version=?1",
            [PUBLIC_HISTORY_VERSION],
        )
        .map_err(public_error)?;
        tx.commit().map_err(public_error)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "public_history_tests.rs"]
mod tests;
