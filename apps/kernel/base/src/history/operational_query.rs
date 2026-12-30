use crate::error::DaemonError;

use super::{HistoryEvent, HistoryEventQuery, OperationalHistoryStore};

impl OperationalHistoryStore {
    pub fn query_events(&self, query: HistoryEventQuery) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if query
            .session_id
            .as_deref()
            .is_some_and(|session_id| self.is_session_purging(session_id))
            || query
                .agent_id
                .as_deref()
                .is_some_and(|agent_id| self.is_agent_purging(agent_id))
        {
            return Ok(Vec::new());
        }
        let connection = self.lock_read_connection(query.session_id.as_deref())?;
        let mut sql = String::from("SELECT event_json FROM history_events WHERE 1 = 1");
        let mut values: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let (purging_sessions, purging_agents) = self.purging_ids_snapshot();
        if !purging_sessions.is_empty() {
            let placeholders = vec!["?"; purging_sessions.len()].join(", ");
            sql.push_str(&format!(
                " AND (session_id IS NULL OR session_id NOT IN ({placeholders}))"
            ));
            for session_id in &purging_sessions {
                values.push(Box::new(session_id.clone()));
            }
        }
        if !purging_agents.is_empty() {
            let placeholders = vec!["?"; purging_agents.len()].join(", ");
            sql.push_str(&format!(
                " AND (agent_id IS NULL OR agent_id NOT IN ({placeholders}))"
            ));
            for agent_id in &purging_agents {
                values.push(Box::new(agent_id.clone()));
            }
        }
        let f_session = normalize_filter(query.session_id);
        let f_agent = normalize_filter(query.agent_id);
        let f_provider = normalize_filter(query.provider);
        let f_model = normalize_filter(query.model);
        let f_workflow = normalize_filter(query.workflow_id);
        let f_machine = normalize_filter(query.machine_id);
        let f_repo = normalize_filter(query.repo_root);
        let f_worktree = normalize_filter(query.worktree_path);
        let f_kind = normalize_filter(query.kind);
        let f_text = normalize_filter(query.text);
        push_optional_filter(&mut sql, &mut values, "session_id", f_session.clone());
        push_optional_filter(&mut sql, &mut values, "agent_id", f_agent.clone());
        push_optional_filter(&mut sql, &mut values, "provider", f_provider.clone());
        push_optional_filter(&mut sql, &mut values, "model", f_model.clone());
        push_optional_filter(&mut sql, &mut values, "workflow_id", f_workflow.clone());
        push_optional_filter(&mut sql, &mut values, "machine_id", f_machine.clone());
        push_optional_filter(&mut sql, &mut values, "repo_root", f_repo.clone());
        push_optional_filter(&mut sql, &mut values, "worktree_path", f_worktree.clone());
        push_optional_filter(&mut sql, &mut values, "kind", f_kind.clone());
        if let Some(after_sequence) = query.after_sequence {
            sql.push_str(" AND sequence > ?");
            values.push(Box::new(after_sequence as i64));
        }
        if let Some(before_sequence) = query.before_sequence {
            sql.push_str(" AND sequence < ?");
            values.push(Box::new(before_sequence as i64));
        }
        if let Some(text) = f_text.as_deref() {
            sql.push_str(" AND (content LIKE ? ESCAPE '\\' OR metadata_text LIKE ? ESCAPE '\\')");
            let pattern = format!("%{}%", escape_sql_like(text));
            values.push(Box::new(pattern.clone()));
            values.push(Box::new(pattern));
        }
        let reverse_before_page = query.before_sequence.is_some() && query.after_sequence.is_none();
        if reverse_before_page {
            sql.push_str(" ORDER BY sequence DESC LIMIT ?");
        } else {
            sql.push_str(" ORDER BY sequence ASC LIMIT ?");
        }
        let limit = query.limit.unwrap_or(100).clamp(1, 500);
        values.push(Box::new(limit as i64));
        let params = rusqlite::params_from_iter(values.iter().map(|value| value.as_ref()));
        let mut statement =
            connection
                .prepare(&sql)
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "prepare operational history query",
                    message: error.to_string(),
                })?;
        let mut rows =
            statement
                .query(params)
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "query operational history",
                    message: error.to_string(),
                })?;
        let mut events = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "read operational history query row",
                message: error.to_string(),
            })?
        {
            let event_json =
                row.get::<_, String>(0)
                    .map_err(|error| DaemonError::SessionHistoryFailed {
                        session_id: None,
                        operation: "read operational history query event",
                        message: error.to_string(),
                    })?;
            let event = serde_json::from_str::<HistoryEvent>(&event_json).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "decode operational history query event",
                    message: error.to_string(),
                }
            })?;
            events.push(event);
        }
        if reverse_before_page {
            events.reverse();
        }
        if self.has_pending_events() {
            let text_lower = f_text.as_deref().map(str::to_lowercase);
            let pending = self.pending_events_matching(|event| {
                if event
                    .session_id
                    .as_deref()
                    .is_some_and(|s| purging_sessions.iter().any(|p| p == s))
                    || event
                        .agent_id
                        .as_deref()
                        .is_some_and(|a| purging_agents.iter().any(|p| p == a))
                {
                    return false;
                }
                if f_session
                    .as_deref()
                    .is_some_and(|v| event.session_id.as_deref() != Some(v))
                    || f_agent
                        .as_deref()
                        .is_some_and(|v| event.agent_id.as_deref() != Some(v))
                    || f_provider
                        .as_deref()
                        .is_some_and(|v| event.provider.as_deref() != Some(v))
                    || f_model
                        .as_deref()
                        .is_some_and(|v| event.model.as_deref() != Some(v))
                    || f_workflow
                        .as_deref()
                        .is_some_and(|v| event.workflow_id.as_deref() != Some(v))
                    || f_machine
                        .as_deref()
                        .is_some_and(|v| event.machine_id.as_deref() != Some(v))
                    || f_repo
                        .as_deref()
                        .is_some_and(|v| event.repo_root.as_deref() != Some(v))
                    || f_worktree
                        .as_deref()
                        .is_some_and(|v| event.worktree_path.as_deref() != Some(v))
                    || f_kind
                        .as_deref()
                        .is_some_and(|v| super::history_event_kind_key(event.kind) != v)
                {
                    return false;
                }
                if query
                    .after_sequence
                    .is_some_and(|after| event.sequence <= after)
                    || query
                        .before_sequence
                        .is_some_and(|before| event.sequence >= before)
                {
                    return false;
                }
                if let Some(needle) = text_lower.as_deref() {
                    let in_content = event
                        .content
                        .as_deref()
                        .is_some_and(|content| content.to_lowercase().contains(needle));
                    let in_meta = super::searchable_metadata(event)
                        .to_lowercase()
                        .contains(needle);
                    if !in_content && !in_meta {
                        return false;
                    }
                }
                true
            });
            events = super::pending_spool::merge_events_asc(events, pending);
            if events.len() > limit {
                if reverse_before_page {
                    let skip = events.len() - limit;
                    events.drain(..skip);
                } else {
                    events.truncate(limit);
                }
            }
        }
        Ok(events)
    }
}

fn normalize_filter(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

fn push_optional_filter(
    sql: &mut String,
    values: &mut Vec<Box<dyn rusqlite::ToSql>>,
    column: &'static str,
    value: Option<String>,
) {
    if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
        sql.push_str(" AND ");
        sql.push_str(column);
        sql.push_str(" = ?");
        values.push(Box::new(value));
    }
}

fn escape_sql_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
