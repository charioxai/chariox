use super::*;

pub(super) fn antigravity_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(gemini_dir) = env::var_os(crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV)
        .or_else(|| env::var_os("GEMINI_HOME"))
        .filter(|value| !value.is_empty())
    {
        roots.push(PathBuf::from(gemini_dir));
    } else if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
        roots.push(PathBuf::from(home).join(".gemini"));
    }
    deduplicate_paths(roots)
}

pub(super) fn antigravity_candidate_paths(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for db in antigravity_sqlite_db_paths(root) {
        if db.is_file() {
            paths.push(db.clone());
        }
        let wal = PathBuf::from(format!("{}-wal", db.display()));
        if wal.is_file() {
            paths.push(wal);
        }
    }
    paths
}

pub(super) fn discover_antigravity_external_sessions(
    root: &Path,
) -> Vec<ExternalProviderSessionRecord> {
    let mut sessions = Vec::new();
    for db_path in antigravity_sqlite_db_paths(root) {
        if !db_path.is_file() {
            continue;
        }
        sessions.extend(discover_antigravity_sqlite_sessions(&db_path));
    }
    deduplicate_external_sessions(sessions)
}

pub(super) fn read_antigravity_observed_turns(
    root: &Path,
    provider_session_id: &str,
) -> Vec<ObservedExternalProviderTurn> {
    for db_path in antigravity_sqlite_db_paths(root) {
        if !db_path.is_file() {
            continue;
        }
        let turns = read_antigravity_sqlite_observed_turns(&db_path, provider_session_id);
        if !turns.is_empty() {
            return latest_observed_turns(turns);
        }
    }
    Vec::new()
}

fn antigravity_sqlite_db_paths(root: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        root.join("conversation_summaries.db"),
        root.join("antigravity-acp")
            .join("conversation_summaries.db"),
        root.join("antigravity-cli")
            .join("conversation_summaries.db"),
        root.join("antigravity").join("conversation_summaries.db"),
    ];
    candidates.sort();
    candidates.dedup();
    candidates
}

fn open_antigravity_sqlite_ro(db_path: &Path) -> Option<Connection> {
    Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
}

fn discover_antigravity_sqlite_sessions(db_path: &Path) -> Vec<ExternalProviderSessionRecord> {
    let Some(connection) = open_antigravity_sqlite_ro(db_path) else {
        return Vec::new();
    };
    let mut statement = match connection.prepare(
        "SELECT conversation_id, title, preview, workspace_uris, last_modified_time
         FROM conversation_summaries
         ORDER BY last_modified_time DESC
         LIMIT ?1",
    ) {
        Ok(statement) => statement,
        Err(_) => return Vec::new(),
    };
    let rows = match statement.query_map([MAX_PROVIDER_FILES as i64], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1).unwrap_or_default(),
            row.get::<_, String>(2).unwrap_or_default(),
            row.get::<_, String>(3).unwrap_or_default(),
            row.get::<_, String>(4).unwrap_or_default(),
        ))
    }) {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };

    let mut records = Vec::new();
    for row in rows.flatten() {
        let (conversation_id, title, preview, workspace_uris, last_modified_raw) = row;
        let conversation_id = conversation_id.trim().to_string();
        if conversation_id.is_empty() {
            continue;
        }
        let first_prompt = if !title.trim().is_empty() {
            Some(title.trim().to_string())
        } else if !preview.trim().is_empty() {
            Some(preview.trim().to_string())
        } else {
            None
        };
        let worktree_path = first_workspace_path(&workspace_uris);
        let last_modified_at_ms = parse_antigravity_timestamp_millis(&last_modified_raw)
            .unwrap_or_else(|| {
                fs::metadata(db_path)
                    .ok()
                    .and_then(|meta| meta.modified().ok())
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| duration.as_millis() as u64)
                    .unwrap_or_else(unix_epoch_ms)
            });
        let capabilities = observed_capabilities(true);
        records.push(record_from_parts(
            "antigravity",
            conversation_id,
            first_prompt,
            worktree_path,
            None,
            last_modified_at_ms,
            None,
            capabilities,
        ));
    }
    records
}

fn read_antigravity_sqlite_observed_turns(
    db_path: &Path,
    provider_session_id: &str,
) -> Vec<ObservedExternalProviderTurn> {
    let Some(connection) = open_antigravity_sqlite_ro(db_path) else {
        return Vec::new();
    };
    let mut statement = match connection.prepare(
        "SELECT chunk_index, last_modified_time, user_body, agent_body
         FROM conversations_fts
         WHERE conversation_id = ?1
         ORDER BY chunk_index ASC",
    ) {
        Ok(statement) => statement,
        Err(_) => return Vec::new(),
    };
    let rows = match statement.query_map([provider_session_id], |row| {
        Ok((
            row.get::<_, i64>(0).unwrap_or(0),
            row.get::<_, String>(1).unwrap_or_default(),
            row.get::<_, String>(2).unwrap_or_default(),
            row.get::<_, String>(3).unwrap_or_default(),
        ))
    }) {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };

    let mut turns = Vec::new();
    for row in rows.flatten() {
        let (chunk_index, modified_raw, user_body, agent_body) = row;
        let observed_at_ms = parse_antigravity_timestamp_millis(&modified_raw);
        if let Some(user_text) = clean_observed_turn_text(Some("user"), user_body) {
            turns.push(ObservedExternalProviderTurn {
                role: ObservedExternalProviderTurnRole::User,
                text: user_text,
                provider_turn_id: Some(format!(
                    "antigravity:{provider_session_id}:u:{chunk_index}"
                )),
                observed_at_ms,
            });
        }
        if let Some(agent_text) = clean_observed_turn_text(Some("assistant"), agent_body) {
            turns.push(ObservedExternalProviderTurn {
                role: ObservedExternalProviderTurnRole::Assistant,
                text: agent_text,
                provider_turn_id: Some(format!(
                    "antigravity:{provider_session_id}:a:{chunk_index}"
                )),
                observed_at_ms,
            });
        }
    }
    turns
}

fn first_workspace_path(workspace_uris_json: &str) -> Option<String> {
    let uris = serde_json::from_str::<Vec<String>>(workspace_uris_json).ok()?;
    uris.into_iter().find_map(|uri| {
        let trimmed = uri.trim();
        let path = trimmed.strip_prefix("file://").unwrap_or(trimmed);
        (!path.is_empty()).then(|| path.to_string())
    })
}

fn parse_antigravity_timestamp_millis(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(ms) = parse_timestamp_millis(trimmed) {
        // Guard against pre-epoch timestamps underflowing i64 -> u64.
        return (ms < (1u64 << 62)).then_some(ms);
    }
    let year = trimmed.get(0..4).and_then(|y| y.parse::<i32>().ok())?;
    if year < 1970 {
        return None;
    }
    // Convert "YYYY-MM-DD HH:MM:SS.ffffff+00:00" to RFC3339 UTC for parse_rfc3339_millis_utc.
    let normalized = trimmed
        .replacen(' ', "T", 1)
        .trim_end_matches("+00:00")
        .to_string();
    let normalized = if normalized.ends_with('Z') {
        normalized
    } else {
        format!("{normalized}Z")
    };
    parse_rfc3339_millis_utc(&normalized).filter(|&ms| ms < (1u64 << 62))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_and_observes_antigravity_sqlite_sessions() {
        let dir = std::env::temp_dir().join(format!(
            "chariox-antigravity-ext-session-{}",
            crate::session::unix_epoch_ms()
        ));
        let cli_dir = dir.join("antigravity-cli");
        fs::create_dir_all(&cli_dir).unwrap();
        let db_path = cli_dir.join("conversation_summaries.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id text PRIMARY KEY,
                title text NOT NULL DEFAULT '',
                preview text NOT NULL DEFAULT '',
                workspace_uris text NOT NULL,
                last_modified_time datetime NOT NULL
            );
            CREATE TABLE conversations_fts (
                conversation_id text,
                chunk_index integer,
                last_modified_time text,
                user_body text,
                agent_body text
            );
            INSERT INTO conversation_summaries VALUES (
                'agy-conv-1',
                'Fix parser bug',
                'Please fix the parser',
                '[\"file:///tmp/demo-repo\"]',
                '2026-11-29 22:09:57.661369+00:00'
            );
            INSERT INTO conversations_fts VALUES (
                'agy-conv-1',
                0,
                '2026-11-29 22:09:57.661369+00:00',
                'Please fix the parser',
                'Fixed the parser bug.'
            );",
        )
        .unwrap();
        drop(conn);

        let discovered = discover_antigravity_external_sessions(&dir);
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].provider, "antigravity");
        assert_eq!(discovered[0].provider_session_id, "agy-conv-1");
        assert_eq!(
            discovered[0].worktree_path.as_deref(),
            Some("/tmp/demo-repo")
        );

        let turns = read_antigravity_observed_turns(&dir, "agy-conv-1");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::User);
        assert_eq!(turns[1].role, ObservedExternalProviderTurnRole::Assistant);
        assert_eq!(
            parse_antigravity_timestamp_millis("0001-01-01 00:00:00+00:00"),
            None
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
