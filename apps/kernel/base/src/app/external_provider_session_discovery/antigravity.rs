use super::*;
use rusqlite::types::ValueRef;

pub fn antigravity_roots() -> Vec<PathBuf> {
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

pub fn antigravity_candidate_paths(root: &Path) -> Vec<PathBuf> {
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

pub fn discover_antigravity_external_sessions(root: &Path) -> Vec<ExternalProviderSessionRecord> {
    let mut sessions = Vec::new();
    for db_path in antigravity_sqlite_db_paths(root) {
        if !db_path.is_file() {
            continue;
        }
        sessions.extend(discover_antigravity_sqlite_sessions(&db_path));
    }
    deduplicate_external_sessions(sessions)
}

pub fn read_antigravity_observed_turns(
    root: &Path,
    provider_session_id: &str,
) -> Vec<ObservedExternalProviderTurn> {
    if is_safe_antigravity_conversation_id(provider_session_id) {
        if let Some(cached_path) =
            cached_provider_transcript_path_in_root("antigravity", provider_session_id, root)
        {
            let turns =
                read_antigravity_transcript_observed_turns(&cached_path, provider_session_id);
            if !turns.is_empty() {
                return latest_observed_turns(turns);
            }
        }
        for transcript_path in antigravity_transcript_paths(root, provider_session_id) {
            if !transcript_path.is_file() {
                continue;
            }
            let turns =
                read_antigravity_transcript_observed_turns(&transcript_path, provider_session_id);
            if !turns.is_empty() {
                return latest_observed_turns(turns);
            }
        }
    }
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

fn antigravity_data_dirs(root: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        root.to_path_buf(),
        root.join("antigravity-acp"),
        root.join("antigravity-cli"),
        root.join("antigravity"),
    ];
    candidates.sort();
    candidates.dedup();
    candidates
}

fn antigravity_sqlite_db_paths(root: &Path) -> Vec<PathBuf> {
    antigravity_data_dirs(root)
        .into_iter()
        .map(|dir| dir.join("conversation_summaries.db"))
        .collect()
}

fn is_safe_antigravity_conversation_id(provider_session_id: &str) -> bool {
    let mut components = Path::new(provider_session_id).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

fn antigravity_transcript_paths(root: &Path, provider_session_id: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for dir in antigravity_data_dirs(root) {
        let logs_dir = dir
            .join("brain")
            .join(provider_session_id)
            .join(".system_generated")
            .join("logs");
        paths.push(logs_dir.join("transcript_full.jsonl"));
        paths.push(logs_dir.join("transcript.jsonl"));
    }
    paths
}

fn read_antigravity_transcript_observed_turns(
    path: &Path,
    provider_session_id: &str,
) -> Vec<ObservedExternalProviderTurn> {
    let Some(fingerprint) = provider_transcript_file_fingerprint(path) else {
        return Vec::new();
    };
    let observed_fingerprint = complete_jsonl_fingerprint(path, fingerprint).unwrap_or(fingerprint);
    let cache_fingerprint = if observed_fingerprint.len == 0 && fingerprint.len > 0 {
        fingerprint
    } else {
        observed_fingerprint
    };
    if let Some(turns) =
        cached_provider_observed_turns("antigravity", provider_session_id, path, cache_fingerprint)
    {
        return turns;
    }
    let previous_transcript =
        cached_provider_observed_transcript_for_path("antigravity", provider_session_id, path);
    if let Some(previous) = previous_transcript.as_ref() {
        if previous.last_observed_offset > 0
            && previous.last_observed_offset <= cache_fingerprint.len
        {
            if let Some(values) = read_antigravity_incremental_jsonl_values(
                path,
                previous.last_observed_offset,
                cache_fingerprint.len,
            ) {
                let mut turns = previous.observed_turns.clone();
                for value in &values {
                    turns.extend(antigravity_observed_turns_from_value(
                        provider_session_id,
                        value,
                    ));
                }
                let turns = latest_observed_turns(turns);
                if !turns.is_empty() {
                    remember_provider_observed_turns(
                        "antigravity",
                        provider_session_id,
                        path,
                        cache_fingerprint,
                        turns.clone(),
                    );
                    return turns;
                }
            }
        }
    }

    let lines = read_recent_jsonl_lines(path);
    let mut turns = Vec::new();
    let mut earliest_step_index = None::<i64>;
    for line in &lines {
        if !antigravity_line_may_contain_turn(line) {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let step_turns = antigravity_observed_turns_from_value(provider_session_id, &value);
        if !step_turns.is_empty() {
            if earliest_step_index.is_none() {
                earliest_step_index = value.get("step_index").and_then(Value::as_i64);
            }
            turns.extend(step_turns);
        }
    }
    let tail_start_offset = cache_fingerprint
        .len
        .saturating_sub(MAX_RECENT_JSONL_TAIL_BYTES);
    prepend_antigravity_user_anchor(
        path,
        provider_session_id,
        earliest_step_index,
        tail_start_offset,
        &mut turns,
    );
    let turns = latest_observed_turns(turns);
    if !turns.is_empty() {
        remember_provider_observed_turns(
            "antigravity",
            provider_session_id,
            path,
            cache_fingerprint,
            turns.clone(),
        );
    }
    turns
}

fn antigravity_line_may_contain_turn(line: &str) -> bool {
    line.contains("\"USER_INPUT\"") || line.contains("\"PLANNER_RESPONSE\"")
}

fn read_antigravity_incremental_jsonl_values(
    path: &Path,
    offset: u64,
    end_offset: u64,
) -> Option<Vec<Value>> {
    let mut file = fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let capped_end = end_offset.min(file_len);
    if offset > capped_end {
        return None;
    }
    let appended_len = capped_end.saturating_sub(offset);
    if appended_len > MAX_RECENT_JSONL_TAIL_BYTES {
        return None;
    }
    if appended_len == 0 {
        return Some(Vec::new());
    }
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return None;
    }
    let mut buf = vec![0u8; appended_len as usize];
    if file.read_exact(&mut buf).is_err() {
        return None;
    }
    let payload = String::from_utf8_lossy(&buf);
    Some(
        payload
            .lines()
            .filter(|line| antigravity_line_may_contain_turn(line))
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect(),
    )
}

fn prepend_antigravity_user_anchor(
    path: &Path,
    provider_session_id: &str,
    earliest_step_index: Option<i64>,
    tail_start_offset: u64,
    turns: &mut Vec<ObservedExternalProviderTurn>,
) {
    if turns
        .first()
        .is_none_or(|turn| turn.role == ObservedExternalProviderTurnRole::User)
    {
        return;
    }
    let Ok(file) = fs::File::open(path) else {
        return;
    };
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut line_start_offset = 0u64;
    let mut latest_user = None;
    loop {
        line.clear();
        let Ok(bytes_read) = reader.read_line(&mut line) else {
            break;
        };
        if bytes_read == 0 {
            break;
        }
        let this_line_start = line_start_offset;
        line_start_offset = line_start_offset.saturating_add(bytes_read as u64);
        if earliest_step_index.is_none()
            && tail_start_offset > 0
            && this_line_start >= tail_start_offset
        {
            break;
        }
        if !line.contains("\"USER_INPUT\"") {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let (Some(limit_step), Some(step_index)) = (
            earliest_step_index,
            value.get("step_index").and_then(Value::as_i64),
        ) {
            if step_index >= limit_step {
                break;
            }
        }
        if let Some(turn) = antigravity_observed_turns_from_value(provider_session_id, &value)
            .into_iter()
            .find(|turn| turn.role == ObservedExternalProviderTurnRole::User)
        {
            latest_user = Some(turn);
        }
    }
    if let Some(anchor) = latest_user {
        turns.insert(0, anchor);
    }
}

fn antigravity_observed_turns_from_value(
    provider_session_id: &str,
    value: &Value,
) -> Vec<ObservedExternalProviderTurn> {
    let step_type = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let observed_at_ms = value
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(parse_antigravity_timestamp_millis);
    let step_id = value
        .get("step_index")
        .and_then(Value::as_i64)
        .map(|index| format!("antigravity:{provider_session_id}:step:{index}"));

    match step_type {
        "USER_INPUT" => {
            let Some(raw_content) = value.get("content").and_then(Value::as_str) else {
                return Vec::new();
            };
            let extracted = extract_antigravity_user_request(raw_content);
            let Some(user_text) = clean_observed_turn_text(Some("user"), extracted.to_string())
            else {
                return Vec::new();
            };
            vec![ObservedExternalProviderTurn {
                role: ObservedExternalProviderTurnRole::User,
                text: user_text,
                provider_turn_id: step_id,
                observed_at_ms,
                user_origin: Default::default(),
            }]
        }
        "PLANNER_RESPONSE" => {
            let Some(raw_content) = value.get("content").and_then(Value::as_str) else {
                return Vec::new();
            };
            let Some(agent_text) =
                clean_observed_turn_text(Some("assistant"), raw_content.to_string())
            else {
                return Vec::new();
            };
            let mut turns = vec![ObservedExternalProviderTurn {
                role: ObservedExternalProviderTurnRole::Assistant,
                text: agent_text,
                provider_turn_id: step_id.clone(),
                observed_at_ms,
                user_origin: Default::default(),
            }];
            let status = value
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let has_tool_calls = value
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_some_and(|calls| !calls.is_empty());
            if status.eq_ignore_ascii_case("DONE") && !has_tool_calls {
                let details = compact_json_text(serde_json::json!({
                    "type": "antigravity_message_completed",
                    "status": status,
                }));
                turns.push(ObservedExternalProviderTurn {
                    role: ObservedExternalProviderTurnRole::Status,
                    text: format!("antigravity message completed\n{details}"),
                    provider_turn_id: step_id.map(|id| format!("{id}:completed")),
                    observed_at_ms,
                    user_origin: Default::default(),
                });
            }
            turns
        }
        _ => Vec::new(),
    }
}

fn extract_antigravity_user_request(content: &str) -> &str {
    let trimmed = content.trim();
    let Some(after_open) = trimmed.strip_prefix("<USER_REQUEST>") else {
        return trimmed;
    };
    if let Some(end) = after_open.rfind("</USER_REQUEST>") {
        return after_open[..end].trim();
    }
    trimmed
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
        let modified_ms = match row.get_ref(1) {
            Ok(ValueRef::Integer(value)) => antigravity_integer_timestamp_millis(value),
            Ok(ValueRef::Text(bytes)) => std::str::from_utf8(bytes)
                .ok()
                .and_then(parse_antigravity_timestamp_millis),
            _ => None,
        };
        Ok((
            row.get::<_, i64>(0).unwrap_or(0),
            modified_ms,
            row.get::<_, String>(2).unwrap_or_default(),
            row.get::<_, String>(3).unwrap_or_default(),
        ))
    }) {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };

    let mut turns = Vec::new();
    for row in rows.flatten() {
        let (chunk_index, observed_at_ms, user_body, agent_body) = row;
        if let Some(user_text) = clean_observed_turn_text(Some("user"), user_body) {
            turns.push(ObservedExternalProviderTurn {
                role: ObservedExternalProviderTurnRole::User,
                text: user_text,
                provider_turn_id: Some(format!(
                    "antigravity:{provider_session_id}:u:{chunk_index}"
                )),
                observed_at_ms,
                user_origin: Default::default(),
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
                user_origin: Default::default(),
            });
        }
    }
    turns
}

fn antigravity_integer_timestamp_millis(raw: i64) -> Option<u64> {
    let value = u64::try_from(raw).ok()?;
    if value >= 100_000_000_000_000_000 {
        Some(value / 1_000_000)
    } else if value >= 100_000_000_000_000 {
        Some(value / 1_000)
    } else if value >= 100_000_000_000 {
        Some(value)
    } else if value >= 100_000_000 {
        Some(value * 1_000)
    } else {
        None
    }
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

    #[test]
    fn reads_antigravity_transcript_full_jsonl_before_fts_indexing_and_handles_appends() {
        let dir = crate::test_temp_dir::TestTempDir::new("chariox-antigravity-r1096-transcript");
        let acp_dir = dir.path().join("antigravity-acp");
        let conv_id = "f590db09-ac2b-4ac2-8fc5-ff593d32fe0c";
        let logs_dir = acp_dir
            .join("brain")
            .join(conv_id)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs_dir).unwrap();

        // Real conversation_summaries.db with empty conversations_fts (the exact state before
        // Antigravity's background FTS indexer runs).
        let db_path = acp_dir.join("conversation_summaries.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id text PRIMARY KEY,
                title text NOT NULL DEFAULT '',
                preview text NOT NULL DEFAULT '',
                workspace_uris text NOT NULL,
                last_modified_time datetime NOT NULL
            );
            CREATE VIRTUAL TABLE conversations_fts USING fts5(
                conversation_id UNINDEXED,
                chunk_index UNINDEXED,
                last_modified_time UNINDEXED,
                user_body,
                agent_body,
                tokenize = 'unicode61 remove_diacritics 2'
            );
            INSERT INTO conversation_summaries VALUES (
                'f590db09-ac2b-4ac2-8fc5-ff593d32fe0c',
                'AGY191_OUTSIDE Response Instruction',
                'Reply only with AGY191_OUTSIDE.',
                '[\"file:///tmp/demo-repo\"]',
                '2026-12-13 19:12:26.796194555+00:00'
            );",
        )
        .unwrap();
        drop(conn);

        let transcript_path = logs_dir.join("transcript_full.jsonl");
        let initial_lines = [
            serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-13T19:12:24Z",
                "content": "<USER_REQUEST>\nReply only with AGY191_OUTSIDE.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-13T19:12:24Z.\n</ADDITIONAL_METADATA>"
            }),
            serde_json::json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T19:12:24Z",
                "tool_calls": [{"name": "read_file", "args": {"Path": "/tmp/a"}}]
            }),
            serde_json::json!({
                "step_index": 2,
                "source": "MODEL",
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-12-13T19:12:25Z",
                "content": "raw tool output should be skipped"
            }),
            serde_json::json!({
                "step_index": 3,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "created_at": "2026-12-13T19:12:25Z",
                "content": "internal system notification should be skipped"
            }),
            serde_json::json!({
                "step_index": 4,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T19:12:26Z",
                "content": "AGY191_OUTSIDE"
            }),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
            + "\n";
        fs::write(&transcript_path, &initial_lines).unwrap();

        let discovered = discover_antigravity_external_sessions(dir.path());
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].provider_session_id, conv_id);

        let turns = read_antigravity_observed_turns(dir.path(), conv_id);
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::User);
        assert_eq!(turns[0].text, "Reply only with AGY191_OUTSIDE.");
        assert_eq!(
            turns[0].provider_turn_id.as_deref(),
            Some("antigravity:f590db09-ac2b-4ac2-8fc5-ff593d32fe0c:step:0")
        );
        assert_eq!(
            turns[0].observed_at_ms,
            parse_rfc3339_millis_utc("2026-12-13T19:12:24Z")
        );
        assert_eq!(turns[1].role, ObservedExternalProviderTurnRole::Assistant);
        assert_eq!(turns[1].text, "AGY191_OUTSIDE");
        assert_eq!(turns[2].role, ObservedExternalProviderTurnRole::Status);
        assert!(
            ExternalProviderObservationPolicy::for_provider("antigravity")
                .status_settles(&turns[2].text),
            "completed final PLANNER_RESPONSE must emit a settling status"
        );
        assert!(
            !provider_observed_transcript_needs_refresh_in_roots(
                "antigravity",
                conv_id,
                &[dir.path().to_path_buf()]
            ),
            "unchanged transcript should stay clean in cache"
        );

        // Append a follow-up outside turn and verify incremental refresh picks it up without duplicates.
        let followup = [
            serde_json::json!({
                "step_index": 5,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-13T19:13:10Z",
                "content": "<USER_REQUEST>\nFollow up outside turn\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>"
            }),
            serde_json::json!({
                "step_index": 6,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T19:13:12Z",
                "content": "AGY191_OUTSIDE_TURN_2"
            }),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
            + "\n";
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&transcript_path)
            .unwrap();
        std::io::Write::write_all(&mut file, followup.as_bytes()).unwrap();
        drop(file);

        assert!(
            provider_observed_transcript_needs_refresh_in_roots(
                "antigravity",
                conv_id,
                &[dir.path().to_path_buf()]
            ),
            "appended transcript must trigger refresh"
        );
        let updated = read_antigravity_observed_turns(dir.path(), conv_id);
        assert_eq!(updated.len(), 6);
        assert_eq!(updated[3].role, ObservedExternalProviderTurnRole::User);
        assert_eq!(updated[3].text, "Follow up outside turn");
        assert_eq!(updated[4].role, ObservedExternalProviderTurnRole::Assistant);
        assert_eq!(updated[4].text, "AGY191_OUTSIDE_TURN_2");
        assert_eq!(updated[5].role, ObservedExternalProviderTurnRole::Status);
    }

    #[test]
    fn falls_back_to_compact_transcript_and_rejects_path_traversal_ids() {
        let dir = crate::test_temp_dir::TestTempDir::new("chariox-antigravity-r1096-compact");
        let conv_id = "compact-only-conv";
        let logs_dir = dir
            .path()
            .join("antigravity-acp")
            .join("brain")
            .join(conv_id)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        fs::write(
            logs_dir.join("transcript.jsonl"),
            format!(
                "{}\n{}\n",
                serde_json::json!({
                    "step_index": 0,
                    "source": "USER_EXPLICIT",
                    "type": "USER_INPUT",
                    "status": "DONE",
                    "created_at": "2026-12-13T19:15:00Z",
                    "content": "<USER_REQUEST>\n<system_context>\n<chariox-work-context>work</chariox-work-context>\n</system_context>\n\nOwned prompt\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nmeta\n</ADDITIONAL_METADATA>"
                }),
                serde_json::json!({
                    "step_index": 1,
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "created_at": "2026-12-13T19:15:01Z",
                    "content": "Owned answer"
                }),
            ),
        )
        .unwrap();

        let turns = read_antigravity_observed_turns(dir.path(), conv_id);
        assert_eq!(turns.len(), 3);
        assert_eq!(
            crate::provider::normalized_observed_prompt_text(&turns[0].text).as_deref(),
            Some("Owned prompt")
        );
        assert_eq!(turns[1].text, "Owned answer");

        assert!(!is_safe_antigravity_conversation_id("../escape"));
        assert!(!is_safe_antigravity_conversation_id("a/b"));
        assert!(!is_safe_antigravity_conversation_id(""));
        assert!(read_antigravity_observed_turns(dir.path(), "../escape").is_empty());
    }

    /// Row 1644: after a restart a turn whose record ends with the final answer is not asked again.
    #[test]
    fn only_a_finished_antigravity_record_has_a_final_answer() {
        for (name, tool_calls, expected) in [
            (
                "finished",
                serde_json::json!([]),
                Some("The parser is fixed."),
            ),
            (
                "between-steps",
                serde_json::json!([{"name": "run_command"}]),
                None,
            ),
        ] {
            let dir = crate::test_temp_dir::TestTempDir::new("chariox-antigravity-final-answer");
            let logs_dir = dir
                .path()
                .join("antigravity-acp")
                .join("brain")
                .join(name)
                .join(".system_generated")
                .join("logs");
            fs::create_dir_all(&logs_dir).unwrap();
            let lines = [
                serde_json::json!({"step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT",
                    "status": "DONE", "created_at": "2026-12-13T19:20:00Z",
                    "content": "<USER_REQUEST>\nFix the parser\n</USER_REQUEST>"}),
                serde_json::json!({"step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE",
                    "status": "DONE", "created_at": "2026-12-13T19:20:01Z",
                    "content": "The parser is fixed.", "tool_calls": tool_calls}),
            ];
            fs::write(
                logs_dir.join("transcript_full.jsonl"),
                lines.map(|line| format!("{line}\n")).concat(),
            )
            .unwrap();
            let turns = read_antigravity_observed_turns(dir.path(), name);
            assert_eq!(
                crate::provider::ExternalProviderObservationPolicy::for_provider("antigravity")
                    .final_answer_since(&turns, 0),
                expected,
                "{name}: {turns:?}"
            );
        }
    }

    #[test]
    fn preserves_antigravity_user_anchor_across_long_tool_runs() {
        let dir = crate::test_temp_dir::TestTempDir::new("chariox-antigravity-r1096-anchor");
        let conv_id = "long-tool-run-conv";
        let logs_dir = dir
            .path()
            .join("antigravity-acp")
            .join("brain")
            .join(conv_id)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs_dir).unwrap();

        let mut lines = Vec::new();
        lines.push(
            serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-13T19:20:00Z",
                "content": "<USER_REQUEST>\nInitial long-running prompt\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>"
            })
            .to_string(),
        );
        for step in 1..=(MAX_JSONL_LINES * 2 + 25) {
            lines.push(
                serde_json::json!({
                    "step_index": step,
                    "source": "MODEL",
                    "type": "GENERIC",
                    "status": "DONE",
                    "created_at": "2026-12-13T19:20:01Z",
                    "content": format!("tool output {step}")
                })
                .to_string(),
            );
        }
        lines.push(
            serde_json::json!({
                "step_index": MAX_JSONL_LINES * 2 + 26,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T19:21:00Z",
                "content": "Final summary after many tools"
            })
            .to_string(),
        );
        fs::write(
            logs_dir.join("transcript_full.jsonl"),
            lines.join("\n") + "\n",
        )
        .unwrap();

        let turns = read_antigravity_observed_turns(dir.path(), conv_id);
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0].role, ObservedExternalProviderTurnRole::User);
        assert_eq!(turns[0].text, "Initial long-running prompt");
        assert_eq!(turns[1].role, ObservedExternalProviderTurnRole::Assistant);
        assert_eq!(turns[1].text, "Final summary after many tools");
        assert_eq!(turns[2].role, ObservedExternalProviderTurnRole::Status);
    }

    #[test]
    fn recovers_new_user_anchor_after_cached_turn_and_large_append() {
        let dir = crate::test_temp_dir::TestTempDir::new("chariox-antigravity-r1096-large-append");
        let conv_id = "cached-then-large-append-conv";
        let logs_dir = dir
            .path()
            .join("antigravity-acp")
            .join("brain")
            .join(conv_id)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        let transcript_path = logs_dir.join("transcript_full.jsonl");

        // Turn 1: observed and cached.
        let turn1 = [
            serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-13T20:00:00Z",
                "content": "<USER_REQUEST>\nFirst cached prompt\n</USER_REQUEST>"
            })
            .to_string(),
            serde_json::json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T20:00:02Z",
                "content": "First cached answer"
            })
            .to_string(),
        ]
        .join("\n")
            + "\n";
        fs::write(&transcript_path, &turn1).unwrap();

        let initial_turns = read_antigravity_observed_turns(dir.path(), conv_id);
        assert_eq!(initial_turns.len(), 3);
        assert_eq!(initial_turns[0].text, "First cached prompt");
        assert_eq!(initial_turns[1].text, "First cached answer");

        // Turn 2: appended with >MAX_RECENT_JSONL_TAIL_BYTES of tool output so incremental
        // reading falls back to tail reading starting after Turn 2's USER_INPUT.
        let mut appended = String::new();
        appended.push_str(
            &serde_json::json!({
                "step_index": 2,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-13T20:01:00Z",
                "content": "<USER_REQUEST>\nSecond outside prompt after large append\n</USER_REQUEST>"
            })
            .to_string(),
        );
        appended.push('\n');
        let chunk = "x".repeat(64 * 1024);
        let filler_steps = (MAX_RECENT_JSONL_TAIL_BYTES as usize / chunk.len()) + 4;
        for i in 0..filler_steps {
            appended.push_str(
                &serde_json::json!({
                    "step_index": 3 + i as i64,
                    "source": "MODEL",
                    "type": "GENERIC",
                    "status": "DONE",
                    "created_at": "2026-12-13T20:01:01Z",
                    "content": chunk
                })
                .to_string(),
            );
            appended.push('\n');
        }
        let final_step_index = 3 + filler_steps as i64;
        appended.push_str(
            &serde_json::json!({
                "step_index": final_step_index,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T20:01:10Z",
                "content": "Second outside answer after large append"
            })
            .to_string(),
        );
        appended.push('\n');

        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&transcript_path)
            .unwrap();
        use std::io::Write;
        file.write_all(appended.as_bytes()).unwrap();
        drop(file);

        let updated_turns = read_antigravity_observed_turns(dir.path(), conv_id);
        assert_eq!(updated_turns.len(), 3);
        assert_eq!(
            updated_turns[0].role,
            ObservedExternalProviderTurnRole::User
        );
        assert_eq!(
            updated_turns[0].text,
            "Second outside prompt after large append"
        );
        assert_eq!(
            updated_turns[0].provider_turn_id.as_deref(),
            Some("antigravity:cached-then-large-append-conv:step:2")
        );
        assert_eq!(
            updated_turns[1].role,
            ObservedExternalProviderTurnRole::Assistant
        );
        assert_eq!(
            updated_turns[1].text,
            "Second outside answer after large append"
        );
        assert_eq!(
            updated_turns[2].role,
            ObservedExternalProviderTurnRole::Status
        );
    }

    #[test]
    fn parses_integer_nanosecond_timestamps_in_fts_fallback() {
        let dir = crate::test_temp_dir::TestTempDir::new("chariox-antigravity-r1096-fts-int");
        let acp_dir = dir.path().join("antigravity-acp");
        fs::create_dir_all(&acp_dir).unwrap();
        let db_path = acp_dir.join("conversation_summaries.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE conversations_fts USING fts5(
                conversation_id UNINDEXED,
                chunk_index UNINDEXED,
                last_modified_time UNINDEXED,
                user_body,
                agent_body
            );
            INSERT INTO conversations_fts VALUES (
                'fts-int-conv',
                -1,
                1797189144569788827,
                '',
                ''
            );
            INSERT INTO conversations_fts VALUES (
                'fts-int-conv',
                0,
                1797189144569788827,
                'Legacy prompt',
                'Legacy answer'
            );",
        )
        .unwrap();
        drop(conn);

        let turns = read_antigravity_observed_turns(dir.path(), "fts-int-conv");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].observed_at_ms, Some(1_797_189_144_569));
        assert_eq!(turns[1].observed_at_ms, Some(1_797_189_144_569));
    }
}
