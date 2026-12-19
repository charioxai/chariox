//! Row 1215: Cloud enrollment adopts the OS owner's existing notification sources,
//! subscriptions, watchers, grants and remote-install metadata atomically on the
//! sole notification writer, keeping every `source_id` stable so existing triggers
//! and subscriptions keep delivering after pairing.
use super::*;

pub(super) fn enroll_owner_in(
    tx: &Transaction<'_>,
    old: &str,
    new: &str,
) -> Result<NotificationOutcome, DaemonError> {
    if old.is_empty() || new.is_empty() || old == new {
        return Ok(NotificationOutcome::Swept);
    }

    // 1. Notification sources (`workflow_notification_exit_sources`): move owner_id and
    // payload_json.owner_user_id while keeping source_id stable.
    let sources: Vec<(String, String, String, String, String, String)> = {
        let mut q = tx
            .prepare(
                "SELECT source_id, kernel_id, session_id, workflow_id, exit_node_id, payload_json
                 FROM workflow_notification_exit_sources
                 WHERE owner_id = ?1",
            )
            .map_err(sql)?;
        let rows = q
            .query_map([old], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        rows
    };
    for (source_id, kernel_id, session_id, workflow_id, exit_node_id, payload_json) in sources {
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM workflow_notification_exit_sources
                    WHERE kernel_id = ?1 AND session_id = ?2 AND workflow_id = ?3
                      AND exit_node_id = ?4 AND owner_id = ?5
                )",
                params![kernel_id, session_id, workflow_id, exit_node_id, new],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if exists {
            continue;
        }
        let mut source: WorkflowNotificationSource = decode(&payload_json)?;
        source.owner_user_id = new.to_owned();
        tx.execute(
            "UPDATE workflow_notification_exit_sources
             SET owner_id = ?1, payload_json = ?2
             WHERE source_id = ?3",
            params![new, encode(&source)?, source_id],
        )
        .map_err(sql)?;
    }

    // 2. Notification subscriptions (`app_automations` with source_kind = 'workflow_completion'):
    // `enroll_app_owner` may already have moved the SQL `owner_id` column, leaving
    // `notification_json` carrying `old`. Rewrite both column and JSON idempotently while
    // preserving a collaborator's `created_by_user_id`.
    let subscriptions: Vec<(String, String, String, Option<String>)> = {
        let mut q = tx
            .prepare(
                "SELECT owner_id, installation_id, automation_id, notification_json
                 FROM app_automations
                 WHERE source_kind = 'workflow_completion'
                   AND (
                     owner_id = ?1
                     OR (
                       owner_id = ?2
                       AND (
                         json_extract(notification_json, '$.owner_user_id') = ?1
                         OR json_extract(notification_json, '$.created_by_user_id') = ?1
                       )
                     )
                   )",
            )
            .map_err(sql)?;
        let rows = q
            .query_map(params![old, new], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        rows
    };
    for (row_owner, installation_id, automation_id, notification_json) in subscriptions {
        let Some(encoded) = enroll_subscription_json(notification_json, old, new)? else {
            continue;
        };
        if row_owner == old {
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM app_automations
                        WHERE owner_id = ?1 AND installation_id = ?2 AND automation_id = ?3
                    )",
                    params![new, installation_id, automation_id],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            if exists {
                continue;
            }
            tx.execute(
                "UPDATE app_automations
                 SET owner_id = ?1, notification_json = ?2
                 WHERE owner_id = ?3 AND installation_id = ?4 AND automation_id = ?5",
                params![new, encoded, old, installation_id, automation_id],
            )
            .map_err(sql)?;
        } else {
            tx.execute(
                "UPDATE app_automations
                 SET notification_json = ?1
                 WHERE owner_id = ?2 AND installation_id = ?3 AND automation_id = ?4",
                params![encoded, row_owner, installation_id, automation_id],
            )
            .map_err(sql)?;
        }
    }

    // 3. Pending notification deliveries (`app_outbox` with source_kind = 'workflow_completion').
    tx.execute(
        "UPDATE OR IGNORE app_outbox
         SET owner_id = ?1
         WHERE source_kind = 'workflow_completion' AND owner_id = ?2",
        params![new, old],
    )
    .map_err(sql)?;

    // 4. Watchers (`notification_watchers`): move owner_id and payload_json.owner_id.
    let watchers: Vec<(String, String)> = {
        let mut q = tx
            .prepare(
                "SELECT watcher_id, payload_json FROM notification_watchers WHERE owner_id = ?1",
            )
            .map_err(sql)?;
        let rows = q
            .query_map([old], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        rows
    };
    for (watcher_id, payload_json) in watchers {
        let mut record: watcher::WatcherRecord = decode(&payload_json)?;
        record.owner_id = new.to_owned();
        tx.execute(
            "UPDATE notification_watchers SET owner_id = ?1, payload_json = ?2 WHERE watcher_id = ?3",
            params![new, encode(&record)?, watcher_id],
        )
        .map_err(sql)?;
    }

    // 5. Simple owner-keyed notification tables.
    for table in [
        "workflow_notification_grants",
        "workflow_notification_generations",
        "workflow_notification_source_fence",
        "workflow_notification_source_cache",
    ] {
        tx.execute(
            &format!("UPDATE OR IGNORE {table} SET owner_id = ?1 WHERE owner_id = ?2"),
            params![new, old],
        )
        .map_err(sql)?;
    }

    // 6. Remote installs (`workflow_notification_remote_installs`): owner_id plus embedded
    // `prior_json` and `desired_json` subscriptions.
    let installs: Vec<(String, String, Option<String>, Option<String>)> = {
        let mut q = tx
            .prepare(
                "SELECT owner_id, subscription_id, prior_json, desired_json
                 FROM workflow_notification_remote_installs
                 WHERE owner_id = ?1
                    OR (
                      owner_id = ?2
                      AND (
                        json_extract(prior_json, '$.owner_user_id') = ?1
                        OR json_extract(prior_json, '$.created_by_user_id') = ?1
                        OR json_extract(desired_json, '$.owner_user_id') = ?1
                        OR json_extract(desired_json, '$.created_by_user_id') = ?1
                      )
                    )",
            )
            .map_err(sql)?;
        let rows = q
            .query_map(params![old, new], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        rows
    };
    for (row_owner, subscription_id, prior_json, desired_json) in installs {
        let prior = enroll_subscription_json(prior_json, old, new)?;
        let desired = enroll_subscription_json(desired_json, old, new)?;
        if row_owner == old {
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM workflow_notification_remote_installs
                        WHERE owner_id = ?1 AND subscription_id = ?2
                    )",
                    params![new, subscription_id],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            if exists {
                continue;
            }
            tx.execute(
                "UPDATE workflow_notification_remote_installs
                 SET owner_id = ?1, prior_json = ?2, desired_json = ?3
                 WHERE owner_id = ?4 AND subscription_id = ?5",
                params![new, prior, desired, old, subscription_id],
            )
            .map_err(sql)?;
        } else {
            tx.execute(
                "UPDATE workflow_notification_remote_installs
                 SET prior_json = ?1, desired_json = ?2
                 WHERE owner_id = ?3 AND subscription_id = ?4",
                params![prior, desired, row_owner, subscription_id],
            )
            .map_err(sql)?;
        }
    }

    Ok(NotificationOutcome::Swept)
}

fn enroll_subscription_json(
    raw: Option<String>,
    old: &str,
    new: &str,
) -> Result<Option<String>, DaemonError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let mut sub: WorkflowNotificationSubscription = decode(&raw)?;
    if sub.owner_user_id == old {
        sub.owner_user_id = new.to_owned();
    }
    if sub.created_by_user_id == old {
        sub.created_by_user_id = new.to_owned();
    }
    Ok(Some(encode(&sub)?))
}
