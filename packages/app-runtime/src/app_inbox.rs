//! Durable App inbox on the kernel writer connection: occurrences from an
//! external source, routed to one installation's declared incoming event.
//! Accepting records the occurrence before the source is acknowledged; the
//! kernel then delivers it to the App's handler at least once, with bounded
//! retries and a visible failed (poison) or expired outcome. Payloads are
//! dropped once an occurrence is settled. Routing grants the App nothing else.

use chariox_app_package::{EventDirection, EventOption, Limits, VerifiedApp};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const MAX_ROUTES: usize = 64;
/// Generator-fed routes one kernel claims; more is refused, not truncated.
pub const MAX_GENERATOR_ROUTES: usize = 4096;
pub const MAX_PENDING: usize = 1024;
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;
pub const MAX_ATTEMPTS: u32 = 8;
pub const PENDING_LIFETIME_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// A settled occurrence is kept this long after it was accepted, so a source
/// replaying it within the window is answered as a duplicate; later it is
/// pruned, and the inbox does not grow with a route's lifetime volume.
pub const DEDUPE_WINDOW_MS: u64 = 2 * PENDING_LIFETIME_MS;
/// Settled rows pruned per accepted occurrence (amortized, on the writer).
const PRUNE_BATCH: usize = 64;
const MAX_BACKOFF_MS: u64 = 60_000;

#[derive(Debug, thiserror::Error)]
pub enum InboxError {
    #[error("app_inbox_database")]
    Database(#[from] rusqlite::Error),
    #[error("app_inbox_invalid")]
    Invalid,
    #[error("app_inbox_not_found")]
    NotFound,
    #[error("app_inbox_schema")]
    Schema,
    #[error("app_inbox_conflict")]
    Conflict,
    #[error("app_inbox_limit")]
    Limit,
    /// Permanent: occurrence payload exceeds `MAX_PAYLOAD_BYTES` and can never be accepted.
    #[error("app_inbox_payload_too_large")]
    PayloadTooLarge,
    /// Retryable backpressure: installation inbox reached `MAX_PENDING` active occurrences.
    #[error("app_inbox_full")]
    Full,
    #[error("app_inbox_corrupt")]
    Corrupt,
}
pub type Result<T> = std::result::Result<T, InboxError>;

/// The publisher-signed incoming event schemas of one verified release.
pub struct IncomingCatalog {
    events: BTreeMap<String, IncomingEvent>,
}

struct IncomingEvent {
    version: u32,
    validator: jsonschema::JSONSchema,
    schema: Value,
    options: Vec<EventOption>,
}

impl IncomingCatalog {
    pub fn compile(package: &impl VerifiedApp) -> Result<Self> {
        let mut events = BTreeMap::new();
        for declaration in &package.declarations().events {
            if declaration.direction == EventDirection::Outgoing {
                continue;
            }
            let validator = chariox_app_package::compile_schema(
                &declaration.payload_schema,
                true,
                &Limits::default(),
            )
            .map_err(|_| InboxError::Schema)?;
            let options = chariox_app_package::event_options(&declaration.payload_schema)
                .map_err(|_| InboxError::Schema)?;
            events.insert(
                declaration.name.clone(),
                IncomingEvent {
                    version: declaration.schema_version,
                    validator,
                    schema: declaration.payload_schema.clone(),
                    options,
                },
            );
        }
        Ok(Self { events })
    }

    /// The declared version of an incoming event, if the release has one.
    pub fn version(&self, name: &str) -> Option<u32> {
        self.events.get(name).map(|event| event.version)
    }

    /// The signed JSON payload schema declared for an incoming event, if present.
    pub fn schema(&self, name: &str) -> Option<&Value> {
        self.events.get(name).map(|event| &event.schema)
    }

    /// The subscription options an incoming event declares.
    pub fn options(&self, name: &str) -> &[EventOption] {
        self.events
            .get(name)
            .map_or(&[], |event| event.options.as_slice())
    }

    pub fn validate(&self, name: &str, payload: &Value) -> Result<()> {
        let event = self.events.get(name).ok_or(InboxError::Schema)?;
        if event.validator.is_valid(payload) {
            Ok(())
        } else {
            Err(InboxError::Schema)
        }
    }
}

/// Routes one external event type to an installation's incoming event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRoute {
    pub route_id: String,
    pub owner_id: String,
    pub installation_id: String,
    pub event_name: String,
    pub source_event_type: String,
    pub source_event_version: u32,
    /// Persisted admission state. Deployment handover pauses an owner's route
    /// while a copy claims its event interest, then resumes it when the copy
    /// leaves. This is not a worker or event-connection health indicator.
    pub active: bool,
    /// The owner's or the App's own pause (protocol 1011), kept apart from the
    /// handover above so a copy leaving never resumes a route someone paused.
    pub paused: bool,
    /// Created by the App itself through its signed `eventRouting` capability
    /// (protocol 1011), not by the owner: only these routes are the App's to
    /// pause or remove, and they end with its connection grant.
    pub app_managed: bool,
    /// Set when occurrences come from an event generator connection; absent
    /// for routes fed only by the owner (`TestAppInboxRoute`).
    pub source: Option<InboxSource>,
}

/// The owner's event generator connection a route subscribes to. The kernel
/// checked the connection with its generator when the route was created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxSource {
    pub generator_id: String,
    pub connection_id: String,
    pub connection_scope: String,
    /// Canonical JSON; `null` when the route takes every occurrence.
    pub filter_json: String,
    /// Schema and publisher manifest identity captured when the route is admitted.
    pub payload_schema_json: Option<String>,
    pub manifest_digest: Option<String>,
}

impl InboxRoute {
    /// Whether the route takes occurrences: not handed over and not paused.
    pub fn admits(&self) -> bool {
        self.active && !self.paused
    }

    /// The opaque id event services deliver this route's occurrences under.
    /// It names no owner or App.
    pub fn binding_id(&self) -> String {
        route_binding_id(&self.owner_id, &self.installation_id, &self.route_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxState {
    Accepted,
    Retryable,
    Delivered,
    Failed,
    Expired,
}
impl InboxState {
    fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "accepted" => Self::Accepted,
            "retryable" => Self::Retryable,
            "delivered" => Self::Delivered,
            "failed" => Self::Failed,
            "expired" => Self::Expired,
            _ => return Err(InboxError::Corrupt),
        })
    }
}

/// A pending occurrence ready for delivery to its installation.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxItem {
    pub sequence: i64,
    pub owner_id: String,
    pub installation_id: String,
    pub route_id: String,
    pub event_name: String,
    pub occurrence_id: String,
    pub payload: Value,
    pub attempts: u32,
    /// The generation whose incoming schema admitted the payload.
    pub accepted_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    New(i64),
    /// The same occurrence with the same content was accepted before.
    Duplicate(i64),
}

pub fn initialize(connection: &Connection) -> Result<()> {
    initialize_tables(connection)?;
    // Protocol 358: routes fed by an event generator connection.
    let has_source: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('app_inbox_routes') WHERE name='binding_id')",
        [],
        |row| row.get(0),
    )?;
    if !has_source {
        connection.execute_batch(
            "ALTER TABLE app_inbox_routes ADD COLUMN binding_id TEXT;
             ALTER TABLE app_inbox_routes ADD COLUMN generator_id TEXT;
             ALTER TABLE app_inbox_routes ADD COLUMN connection_id TEXT;
             ALTER TABLE app_inbox_routes ADD COLUMN connection_scope TEXT;
             ALTER TABLE app_inbox_routes ADD COLUMN filter_json TEXT;",
        )?;
    }
    let has_pause: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('app_inbox_routes') WHERE name='paused')",
        [],
        |row| row.get(0),
    )?;
    if !has_pause {
        connection.execute_batch(
            "ALTER TABLE app_inbox_routes ADD COLUMN paused INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE app_inbox_routes ADD COLUMN app_managed INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    for column in ["payload_schema_json", "manifest_digest", "instance_id"] {
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('app_inbox_routes') WHERE name=?1)",
            [column],
            |r| r.get(0),
        )?;
        if !exists {
            connection.execute_batch(&format!(
                "ALTER TABLE app_inbox_routes ADD COLUMN {column} TEXT;"
            ))?;
        }
    }
    for (column, definition) in [
        ("overflow_rejected", "INTEGER NOT NULL DEFAULT 0"),
        ("last_overflow_at_ms", "INTEGER"),
    ] {
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('app_inbox_routes') WHERE name=?1)",
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            connection.execute_batch(&format!(
                "ALTER TABLE app_inbox_routes ADD COLUMN {column} {definition};"
            ))?;
        }
    }
    let has_in_flight: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('app_inbox') WHERE name='in_flight')",
        [],
        |row| row.get(0),
    )?;
    if !has_in_flight {
        connection.execute_batch(
            "ALTER TABLE app_inbox ADD COLUMN in_flight INTEGER NOT NULL DEFAULT 0 CHECK(in_flight IN (0,1));",
        )?;
    }
    // Clear any in-flight claims left behind by a prior kernel crash: no handler is running at startup.
    connection.execute("UPDATE app_inbox SET in_flight=0 WHERE in_flight!=0", [])?;
    connection.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS app_inbox_routes_binding ON app_inbox_routes(binding_id);
         CREATE INDEX IF NOT EXISTS app_inbox_routes_generator ON app_inbox_routes(generator_id);",
    )?;
    Ok(())
}

fn initialize_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_inbox_routes (
            owner_id TEXT NOT NULL, installation_id TEXT NOT NULL, route_id TEXT NOT NULL,
            event_name TEXT NOT NULL, source_event_type TEXT NOT NULL,
            source_event_version INTEGER NOT NULL CHECK(source_event_version>0),
            active INTEGER NOT NULL CHECK(active IN (0,1)), created_at_ms INTEGER NOT NULL,
            PRIMARY KEY(owner_id,installation_id,route_id)
         );
         CREATE TABLE IF NOT EXISTS app_inbox_scheduled_receipts (
            owner_id TEXT NOT NULL,
            installation_id TEXT NOT NULL,
            route_id TEXT NOT NULL,
            slot_ms INTEGER NOT NULL,
            PRIMARY KEY(owner_id,installation_id,route_id,slot_ms)
         );
         CREATE TABLE IF NOT EXISTS app_inbox (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            owner_id TEXT NOT NULL, installation_id TEXT NOT NULL, route_id TEXT NOT NULL,
            event_name TEXT NOT NULL, occurrence_id TEXT NOT NULL, content_digest TEXT NOT NULL,
            payload_json TEXT, accepted_generation INTEGER NOT NULL, delivered_generation INTEGER,
            accepted_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL,
            state TEXT NOT NULL CHECK(state IN ('accepted','retryable','delivered','failed','expired')),
            attempts INTEGER NOT NULL CHECK(attempts>=0 AND attempts<=8),
            next_attempt_at_ms INTEGER NOT NULL,
            in_flight INTEGER NOT NULL DEFAULT 0 CHECK(in_flight IN (0,1)),
            UNIQUE(owner_id,installation_id,route_id,occurrence_id)
         );
         CREATE INDEX IF NOT EXISTS app_inbox_due ON app_inbox(state,next_attempt_at_ms,sequence);
         CREATE INDEX IF NOT EXISTS app_inbox_installation_state ON app_inbox(owner_id,installation_id,state,accepted_at_ms);
         CREATE INDEX IF NOT EXISTS app_inbox_settled ON app_inbox(state,accepted_at_ms);",
    )?;
    Ok(())
}

fn text(value: &str) -> Result<()> {
    if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(InboxError::Invalid);
    }
    Ok(())
}

pub fn create_route_in(tx: &Connection, route: &InboxRoute, now_ms: u64) -> Result<()> {
    for value in [
        &route.route_id,
        &route.owner_id,
        &route.installation_id,
        &route.event_name,
        &route.source_event_type,
    ] {
        text(value)?;
    }
    if route.source_event_version == 0 {
        return Err(InboxError::Invalid);
    }
    if let Some(source) = &route.source {
        for value in [
            &source.generator_id,
            &source.connection_id,
            &source.connection_scope,
        ] {
            text(value)?;
        }
        if source.filter_json.len() > 4096 {
            return Err(InboxError::Invalid);
        }
    }
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM app_inbox_routes WHERE owner_id=?1 AND installation_id=?2",
        params![route.owner_id, route.installation_id],
        |row| row.get(0),
    )?;
    if count as usize >= MAX_ROUTES {
        return Err(InboxError::Limit);
    }
    if route.source.is_some() {
        let generator_fed: i64 = tx.query_row(
            "SELECT count(*) FROM app_inbox_routes WHERE generator_id IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        if generator_fed as usize >= MAX_GENERATOR_ROUTES {
            return Err(InboxError::Limit);
        }
    }
    let source = route.source.as_ref();
    let instance_id = next_route_instance_id(now_ms);
    tx.execute(
        "INSERT INTO app_inbox_routes(route_id,owner_id,installation_id,event_name,
            source_event_type,source_event_version,active,paused,created_at_ms,
            binding_id,generator_id,connection_id,connection_scope,filter_json,payload_schema_json,manifest_digest,app_managed,instance_id)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
        params![
            route.route_id,
            route.owner_id,
            route.installation_id,
            route.event_name,
            route.source_event_type,
            route.source_event_version,
            route.active,
            route.paused,
            now_ms as i64,
            route.binding_id(),
            source.map(|source| &source.generator_id),
            source.map(|source| &source.connection_id),
            source.map(|source| &source.connection_scope),
            source.map(|source| &source.filter_json),
            source.and_then(|source| source.payload_schema_json.as_deref()),
            source.and_then(|source| source.manifest_digest.as_deref()),
            route.app_managed,
            instance_id,
        ],
    )
    .map_err(|error| match error {
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            InboxError::Conflict
        }
        error => error.into(),
    })?;
    Ok(())
}

fn next_route_instance_id(now_ms: u64) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "ri-{now_ms:016x}-{:08x}-{seq:016x}-{:016x}",
        std::process::id(),
        nanos as u64
    )
}

/// Returns the unique durable route instance identifier for `(owner_id, installation_id, route_id)`.
pub fn route_instance_id(
    connection: &Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
) -> Result<Option<String>> {
    let row: Option<(Option<String>, i64)> = connection
        .query_row(
            "SELECT instance_id, created_at_ms FROM app_inbox_routes
             WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3",
            params![owner_id, installation_id, route_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(row.map(|(instance_id, created_at_ms)| {
        instance_id.unwrap_or_else(|| format!("legacy-{created_at_ms}"))
    }))
}

/// Removing a route stops new acceptance without discarding acknowledged
/// occurrences. Pending delivery and settled dedupe receipts retain their
/// original identities, including when the route name is reused.
pub fn remove_route_in(
    tx: &Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
) -> Result<()> {
    let removed = tx.execute(
        "DELETE FROM app_inbox_routes WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3",
        params![owner_id, installation_id, route_id],
    )?;
    if removed == 0 {
        return Err(InboxError::NotFound);
    }
    tx.execute(
        "DELETE FROM app_inbox_scheduled_receipts
         WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3",
        params![owner_id, installation_id, route_id],
    )?;
    Ok(())
}

/// Pauses or resumes a route on the owner's or the App's request. A paused
/// route accepts no occurrence; those it already accepted are still delivered.
pub fn set_route_paused_in(
    tx: &Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
    paused: bool,
) -> Result<()> {
    let changed = tx.execute(
        "UPDATE app_inbox_routes SET paused=?4 WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3",
        params![owner_id, installation_id, route_id, paused],
    )?;
    if changed == 0 {
        return Err(InboxError::NotFound);
    }
    Ok(())
}

/// The deployment handover pauses or resumes an owner's route. A paused route accepts no
/// occurrence; those it already accepted are still delivered.
pub fn set_route_active_in(
    tx: &Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
    active: bool,
) -> Result<()> {
    let changed = tx.execute(
        "UPDATE app_inbox_routes SET active=?4 WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3",
        params![owner_id, installation_id, route_id, active],
    )?;
    if changed == 0 {
        return Err(InboxError::NotFound);
    }
    Ok(())
}

/// An uninstalled App keeps no routes: a reinstall starts with none, and the
/// owner adds them again.
pub fn remove_all_routes_in(
    tx: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM app_inbox_routes WHERE owner_id=?1 AND installation_id=?2",
        params![owner_id, installation_id],
    )?;
    tx.execute(
        "DELETE FROM app_inbox_scheduled_receipts WHERE owner_id=?1 AND installation_id=?2",
        params![owner_id, installation_id],
    )?;
    tx.execute(
        "DELETE FROM app_inbox WHERE owner_id=?1 AND installation_id=?2",
        params![owner_id, installation_id],
    )?;
    Ok(())
}

/// Deletes an exact scheduled-slot receipt strictly AFTER the schedule outbox row has been
/// durably acknowledged, keeping `app_inbox_scheduled_receipts` bounded to unacked outbox rows.
pub fn prune_scheduled_receipt_in(
    tx: &Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
    slot_ms: i64,
) -> Result<()> {
    tx.execute(
        "DELETE FROM app_inbox_scheduled_receipts
         WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3 AND slot_ms=?4",
        params![owner_id, installation_id, route_id, slot_ms],
    )?;
    Ok(())
}

fn route_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<InboxRoute> {
    let generator_id: Option<String> = row.get(7)?;
    Ok(InboxRoute {
        route_id: row.get(0)?,
        owner_id: row.get(1)?,
        installation_id: row.get(2)?,
        event_name: row.get(3)?,
        source_event_type: row.get(4)?,
        source_event_version: row.get(5)?,
        active: row.get(6)?,
        paused: row.get(13)?,
        app_managed: row.get(14)?,
        source: match generator_id {
            Some(generator_id) => Some(InboxSource {
                generator_id,
                connection_id: row.get(8)?,
                connection_scope: row.get(9)?,
                filter_json: row.get(10)?,
                payload_schema_json: row.get(11)?,
                manifest_digest: row.get(12)?,
            }),
            None => None,
        },
    })
}
const ROUTE_COLUMNS: &str = "route_id,owner_id,installation_id,event_name,source_event_type,\
    source_event_version,active,generator_id,connection_id,connection_scope,filter_json,payload_schema_json,manifest_digest,paused,app_managed";

/// Every route an event generator feeds, across owners, for the kernel's
/// subscription and delivery claims.
/// The binding id of `route_id`; see [`InboxRoute::binding_id`].
pub fn route_binding_id(owner_id: &str, installation_id: &str, route_id: &str) -> String {
    let digest = Sha256::digest(
        [
            owner_id.as_bytes(),
            b"\0",
            installation_id.as_bytes(),
            b"\0",
            route_id.as_bytes(),
        ]
        .concat(),
    );
    format!("app-route-{}", &format!("{digest:x}")[..40])
}

pub fn generator_routes(connection: &Connection) -> Result<Vec<InboxRoute>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {ROUTE_COLUMNS} FROM app_inbox_routes WHERE generator_id IS NOT NULL
         ORDER BY owner_id,installation_id,route_id LIMIT ?1"
    ))?;
    let routes = statement
        .query_map([MAX_GENERATOR_ROUTES as i64 + 1], route_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if routes.len() > MAX_GENERATOR_ROUTES {
        return Err(InboxError::Limit);
    }
    Ok(routes)
}

pub fn route(
    connection: &Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
) -> Result<Option<InboxRoute>> {
    Ok(connection
        .query_row(
            &format!(
                "SELECT {ROUTE_COLUMNS} FROM app_inbox_routes
                 WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3"
            ),
            params![owner_id, installation_id, route_id],
            route_row,
        )
        .optional()?)
}

pub fn routes(
    connection: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<Vec<InboxRoute>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {ROUTE_COLUMNS} FROM app_inbox_routes
         WHERE owner_id=?1 AND installation_id=?2 ORDER BY route_id"
    ))?;
    let routes = statement
        .query_map(params![owner_id, installation_id], route_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(routes)
}

/// Records one source occurrence for its route, in the caller's transaction.
/// The payload must already be validated against the App's incoming schema.
pub fn accept_in(
    tx: &Connection,
    route: &InboxRoute,
    occurrence_id: &str,
    payload: &Value,
    generation: u64,
    now_ms: u64,
) -> Result<Accepted> {
    text(occurrence_id)?;
    if !route.admits() {
        return Err(InboxError::NotFound);
    }
    let payload_json = serde_json::to_string(payload).map_err(|_| InboxError::Invalid)?;
    if payload_json.len() > MAX_PAYLOAD_BYTES {
        return Err(InboxError::PayloadTooLarge);
    }
    // Settled occurrences past the dedupe window go, a bounded batch at a time.
    tx.execute(
        "DELETE FROM app_inbox WHERE sequence IN (
           SELECT sequence FROM app_inbox WHERE owner_id=?1 AND installation_id=?2
           AND state IN ('delivered','failed','expired') AND accepted_at_ms<=?3 LIMIT ?4)",
        params![
            route.owner_id,
            route.installation_id,
            now_ms.saturating_sub(DEDUPE_WINDOW_MS) as i64,
            PRUNE_BATCH as i64
        ],
    )?;
    let canonical = serde_json_canonicalizer::to_vec(payload).map_err(|_| InboxError::Invalid)?;
    let content_digest = format!("sha256:{:x}", Sha256::digest(&canonical));
    let existing: Option<(i64, String)> = tx
        .query_row(
            "SELECT sequence,content_digest FROM app_inbox WHERE owner_id=?1 AND installation_id=?2
             AND route_id=?3 AND occurrence_id=?4",
            params![
                route.owner_id,
                route.installation_id,
                route.route_id,
                occurrence_id
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((sequence, digest)) = existing {
        return if digest == content_digest {
            Ok(Accepted::Duplicate(sequence))
        } else {
            Err(InboxError::Conflict)
        };
    }
    // For scheduled occurrences (`source_event_type == "chariox.schedule"`, `occurrence_id ==
    // "<route_id>:<slot_ms>"`), persist an EXACT `(owner_id, installation_id, route_id, slot_ms)`
    // receipt in `app_inbox_scheduled_receipts` in the SAME transaction as the inbox insert.
    // Exact per-slot receipts stay idempotent past the 14-day `DEDUPE_WINDOW_MS` pruning window
    // while NEVER allowing a later slot B to shadow an earlier deferred slot A.
    let scheduled_slot_ms = if route.source_event_type == "chariox.schedule" {
        scheduled_occurrence_slot_ms(&route.route_id, occurrence_id)
    } else {
        None
    };
    if let Some(slot_ms) = scheduled_slot_ms {
        let already_handed_off: bool = tx
            .query_row(
                "SELECT 1 FROM app_inbox_scheduled_receipts
                 WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3 AND slot_ms=?4",
                params![
                    route.owner_id,
                    route.installation_id,
                    route.route_id,
                    slot_ms
                ],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if already_handed_off {
            return Ok(Accepted::Duplicate(0));
        }
    }
    let mut pending: i64 = tx.query_row(
        "SELECT count(*) FROM app_inbox WHERE owner_id=?1 AND installation_id=?2
         AND state IN ('accepted','retryable')",
        params![route.owner_id, route.installation_id],
        |row| row.get(0),
    )?;
    if pending as usize >= MAX_PENDING {
        // Expire overdue unclaimed pending occurrences only when at capacity so
        // stale rows never pin the inbox full, while leaving claimed in-flight
        // rows untouched through handler settlement.
        tx.execute(
            "UPDATE app_inbox SET state='expired',payload_json=NULL
             WHERE owner_id=?1 AND installation_id=?2
               AND state IN ('accepted','retryable') AND in_flight=0 AND expires_at_ms<=?3",
            params![route.owner_id, route.installation_id, now_ms as i64],
        )?;
        pending = tx.query_row(
            "SELECT count(*) FROM app_inbox WHERE owner_id=?1 AND installation_id=?2
             AND state IN ('accepted','retryable')",
            params![route.owner_id, route.installation_id],
            |row| row.get(0),
        )?;
    }
    if pending as usize >= MAX_PENDING {
        tx.execute(
            "UPDATE app_inbox_routes
             SET overflow_rejected = overflow_rejected + 1, last_overflow_at_ms = ?4
             WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3",
            params![
                route.owner_id,
                route.installation_id,
                route.route_id,
                now_ms as i64
            ],
        )?;
        return Err(InboxError::Full);
    }
    tx.execute(
        "INSERT INTO app_inbox(owner_id,installation_id,route_id,event_name,occurrence_id,
            content_digest,payload_json,accepted_generation,accepted_at_ms,expires_at_ms,
            state,attempts,next_attempt_at_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'accepted',0,?9)",
        params![
            route.owner_id,
            route.installation_id,
            route.route_id,
            route.event_name,
            occurrence_id,
            content_digest,
            payload_json,
            generation as i64,
            now_ms as i64,
            now_ms.saturating_add(PENDING_LIFETIME_MS) as i64
        ],
    )?;
    let sequence = tx.last_insert_rowid();
    if let Some(slot_ms) = scheduled_slot_ms {
        tx.execute(
            "INSERT OR IGNORE INTO app_inbox_scheduled_receipts(
                owner_id, installation_id, route_id, slot_ms
             ) VALUES(?1, ?2, ?3, ?4)",
            params![
                route.owner_id,
                route.installation_id,
                route.route_id,
                slot_ms
            ],
        )?;
    }
    Ok(Accepted::New(sequence))
}

fn scheduled_occurrence_slot_ms(route_id: &str, occurrence_id: &str) -> Option<i64> {
    let rest = occurrence_id.strip_prefix(route_id)?;
    let slot = rest.strip_prefix(':')?;
    slot.parse::<i64>().ok()
}

/// Pending occurrences due for delivery, oldest first. Expired unclaimed ones are
/// settled first so they are never delivered.
pub fn due(tx: &Connection, now_ms: u64, limit: usize) -> Result<Vec<InboxItem>> {
    tx.execute(
        "UPDATE app_inbox SET state='expired',payload_json=NULL
         WHERE state IN ('accepted','retryable') AND in_flight=0 AND expires_at_ms<=?1",
        [now_ms as i64],
    )?;
    // Every pass also prunes a bounded batch of settled occurrences past the
    // dedupe window, so an idle or uninstalled installation's rows go too.
    if let Some(cutoff) = now_ms.checked_sub(DEDUPE_WINDOW_MS) {
        tx.execute(
            "DELETE FROM app_inbox WHERE sequence IN (
               SELECT sequence FROM app_inbox WHERE state IN ('delivered','failed','expired')
               AND accepted_at_ms<=?1 LIMIT ?2)",
            params![cutoff as i64, PRUNE_BATCH as i64],
        )?;
    }
    let mut statement = tx.prepare(
        "SELECT sequence,owner_id,installation_id,route_id,event_name,occurrence_id,
            payload_json,attempts,accepted_generation
         FROM app_inbox
         WHERE state IN ('accepted','retryable') AND in_flight=0 AND next_attempt_at_ms<=?1
         ORDER BY sequence LIMIT ?2",
    )?;
    let rows = statement.query_map(params![now_ms as i64, limit as i64], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, u32>(7)?,
            row.get::<_, i64>(8)? as u64,
        ))
    })?;
    rows.map(|row| {
        let (
            sequence,
            owner_id,
            installation_id,
            route_id,
            event_name,
            occurrence_id,
            payload,
            attempts,
            accepted_generation,
        ) = row?;
        let payload = serde_json::from_str(&payload.ok_or(InboxError::Corrupt)?)
            .map_err(|_| InboxError::Corrupt)?;
        Ok(InboxItem {
            sequence,
            owner_id,
            installation_id,
            route_id,
            event_name,
            occurrence_id,
            payload,
            attempts,
            accepted_generation,
        })
    })
    .collect()
}

fn pending_update(tx: &Connection, sql: &str, args: impl rusqlite::Params) -> Result<()> {
    if tx.execute(sql, args)? == 0 {
        return Err(InboxError::NotFound);
    }
    Ok(())
}

/// Claims one unclaimed pending occurrence immediately before invoking its handler.
/// Marks the row `in_flight=1` while strictly before `expires_at_ms` and returns
/// `Ok(Some(expires_at_ms))` so concurrent capacity sweeps cannot expire or clear
/// its payload while the handler runs.
/// If `expires_at_ms <= now_ms`, settles the unclaimed row as `expired` and returns `Ok(None)`.
/// Any failure reading or decoding `expires_at_ms` returns `Err(...)` so the caller's
/// transaction rolls back and never commits a leaked `in_flight=1` claim.
pub fn claim_delivery_in(tx: &Connection, sequence: i64, now_ms: u64) -> Result<Option<u64>> {
    tx.execute(
        "UPDATE app_inbox SET state='expired',payload_json=NULL,in_flight=0
         WHERE sequence=?1 AND state IN ('accepted','retryable') AND in_flight=0 AND expires_at_ms<=?2",
        params![sequence, now_ms as i64],
    )?;
    let expires_at_ms: Option<i64> = tx
        .query_row(
            "UPDATE app_inbox SET in_flight=1
             WHERE sequence=?1 AND state IN ('accepted','retryable') AND in_flight=0 AND expires_at_ms>?2
             RETURNING expires_at_ms",
            params![sequence, now_ms as i64],
            |row| row.get(0),
        )
        .optional()?;
    match expires_at_ms {
        Some(value) => Ok(Some(u64::try_from(value).map_err(|_| InboxError::Corrupt)?)),
        None => Ok(None),
    }
}

/// Expires a claimed in-flight occurrence whose deadline passed before
/// its handler was actually dispatched.
pub fn expire_claimed_in(tx: &Connection, sequence: i64) -> Result<()> {
    pending_update(
        tx,
        "UPDATE app_inbox SET state='expired',payload_json=NULL,in_flight=0
         WHERE sequence=?1 AND state IN ('accepted','retryable') AND in_flight=1",
        params![sequence],
    )
}

/// The App's handler returned for this occurrence. Claimed in-flight rows stay
/// protected from expiry sweeps through settlement, so completed work always
/// settles cleanly while expired unclaimed rows can never be marked delivered.
pub fn delivered_in(tx: &Connection, sequence: i64, generation: u64) -> Result<()> {
    pending_update(
        tx,
        "UPDATE app_inbox SET state='delivered',payload_json=NULL,delivered_generation=?2,in_flight=0
         WHERE sequence=?1 AND state IN ('accepted','retryable')",
        params![sequence, generation as i64],
    )
}

/// A failed delivery: back off, and settle as failed (poison) after the last
/// attempt.
pub fn failed_attempt_in(tx: &Connection, sequence: i64, now_ms: u64) -> Result<InboxState> {
    let attempts: u32 = tx
        .query_row(
            "SELECT attempts FROM app_inbox WHERE sequence=?1 AND state IN ('accepted','retryable')",
            [sequence],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(InboxError::NotFound)?;
    let attempts = attempts + 1;
    if attempts >= MAX_ATTEMPTS {
        pending_update(
            tx,
            "UPDATE app_inbox SET state='failed',payload_json=NULL,attempts=?2,in_flight=0 WHERE sequence=?1",
            params![sequence, attempts],
        )?;
        return Ok(InboxState::Failed);
    }
    let backoff = (1_000u64 << attempts.min(6)).min(MAX_BACKOFF_MS);
    pending_update(
        tx,
        "UPDATE app_inbox SET state='retryable',attempts=?2,next_attempt_at_ms=?3,in_flight=0 WHERE sequence=?1",
        params![sequence, attempts, now_ms.saturating_add(backoff) as i64],
    )?;
    Ok(InboxState::Retryable)
}

/// An occurrence that can no longer be delivered as accepted (an update
/// removed its event or changed its schema) fails at once, visibly.
pub fn undeliverable_in(tx: &Connection, sequence: i64) -> Result<()> {
    pending_update(
        tx,
        "UPDATE app_inbox SET state='failed',payload_json=NULL,in_flight=0
         WHERE sequence=?1 AND state IN ('accepted','retryable')",
        params![sequence],
    )
}

/// Wait without spending an attempt (the App is starting or updating).
pub fn postpone_in(tx: &Connection, sequence: i64, until_ms: u64) -> Result<()> {
    pending_update(
        tx,
        "UPDATE app_inbox SET next_attempt_at_ms=?2,in_flight=0
         WHERE sequence=?1 AND state IN ('accepted','retryable')",
        params![sequence, until_ms as i64],
    )
}

pub fn state(connection: &Connection, sequence: i64) -> Result<InboxState> {
    let value: String = connection
        .query_row(
            "SELECT state FROM app_inbox WHERE sequence=?1",
            [sequence],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(InboxError::NotFound)?;
    InboxState::parse(&value)
}

/// One occurrence without its payload: what the owner's notice names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrenceSummary {
    pub owner_id: String,
    pub installation_id: String,
    pub route_id: String,
    pub event_name: String,
    pub occurrence_id: String,
    pub attempts: u32,
}

pub fn occurrence(connection: &Connection, sequence: i64) -> Result<OccurrenceSummary> {
    connection
        .query_row(
            "SELECT owner_id,installation_id,route_id,event_name,occurrence_id,attempts
             FROM app_inbox WHERE sequence=?1",
            [sequence],
            |row| {
                Ok(OccurrenceSummary {
                    owner_id: row.get(0)?,
                    installation_id: row.get(1)?,
                    route_id: row.get(2)?,
                    event_name: row.get(3)?,
                    occurrence_id: row.get(4)?,
                    attempts: row.get(5)?,
                })
            },
        )
        .optional()?
        .ok_or(InboxError::NotFound)
}

/// Retained occurrence outcomes for one owner's installation and route name.
/// Route lists expose these only while the route exists; a replacement route
/// with the same name includes retained outcomes from its predecessor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InboxCounts {
    pub pending: u64,
    pub delivered: u64,
    pub failed: u64,
    pub expired: u64,
    /// Cumulative delivery attempts refused with retryable backpressure because
    /// the installation inbox was full (each retry while full increments this).
    pub overflow_rejected: u64,
    pub last_overflow_at_ms: Option<u64>,
}

pub fn counts(connection: &Connection, route: &InboxRoute) -> Result<InboxCounts> {
    let mut statement = connection.prepare(
        "SELECT state,count(*) FROM app_inbox WHERE owner_id=?1 AND installation_id=?2
         AND route_id=?3 GROUP BY state",
    )?;
    let mut counts = InboxCounts::default();
    for row in statement.query_map(
        params![route.owner_id, route.installation_id, route.route_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64)),
    )? {
        let (state, count) = row?;
        match InboxState::parse(&state)? {
            InboxState::Accepted | InboxState::Retryable => counts.pending += count,
            InboxState::Delivered => counts.delivered += count,
            InboxState::Failed => counts.failed += count,
            InboxState::Expired => counts.expired += count,
        }
    }
    if let Some((overflow_rejected, last_overflow_at_ms)) = connection
        .query_row(
            "SELECT overflow_rejected, last_overflow_at_ms FROM app_inbox_routes
             WHERE owner_id=?1 AND installation_id=?2 AND route_id=?3",
            params![route.owner_id, route.installation_id, route.route_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?.max(0) as u64,
                    row.get::<_, Option<i64>>(1)?
                        .and_then(|value| u64::try_from(value).ok()),
                ))
            },
        )
        .optional()?
    {
        counts.overflow_rejected = overflow_rejected;
        counts.last_overflow_at_ms = last_overflow_at_ms;
    }
    Ok(counts)
}
