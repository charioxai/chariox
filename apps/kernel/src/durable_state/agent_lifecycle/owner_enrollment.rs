//! Row 2006: the first sign-in gives a Room its signed-in owner; the Room's tasks and goals follow.
use super::*;

/// Gives the tasks and goals of `rooms` that `old` owns to `new`. Without it nobody can edit or stop
/// the work that was there before the sign-in. A second pass finds nothing and writes nothing.
pub(in crate::durable_state) fn enroll_owner_in<'a>(
    tx: &Transaction<'_>,
    rooms: impl IntoIterator<Item = &'a str>,
    old: &str,
    new: &str,
) -> Result<(), DaemonError> {
    if old.is_empty() || new.is_empty() || old == new {
        return Ok(());
    }
    let mut tasks = tx
        .prepare(
            "UPDATE agent_tasks SET payload=CASE json_extract(payload,'$.goal.owner_user_id') WHEN ?2
                 THEN json_set(payload,'$.owner_user_id',?3,'$.goal.owner_user_id',?3)
                 ELSE json_set(payload,'$.owner_user_id',?3) END
             WHERE room_id=?1
                 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.owner_user_id')=?2 END",
        )
        .map_err(sql)?;
    for room in rooms {
        tasks.execute(params![room, old, new]).map_err(sql)?;
    }
    Ok(())
}

impl DurableKernelStateStore {
    pub(crate) fn enroll_task_owner(
        &self,
        rooms: Vec<String>,
        old: &str,
        new: &str,
    ) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::EnrollOwner {
            rooms,
            old: old.into(),
            new: new.into(),
        })
        .map(|_| ())
    }
}
