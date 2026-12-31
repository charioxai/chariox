//! MP-08 / MP-10: bounded cross-agent content in the initial outline round trip.
use super::*;
use crate::local::SessionHistoryOutlineBlob;

pub(super) const PREFETCH_AGENT_FRAMING_BYTES: usize = 32;

pub fn prefetch_outline_blobs(
    store: &OperationalHistoryStore,
    session_id: &str,
    agents: &mut [SessionHistoryOutlineAgent],
    imports: &BTreeMap<String, ExternalProviderImportMetadata>,
    max_bytes: usize,
) -> Result<(), DaemonError> {
    let mut remaining_bytes =
        max_bytes.saturating_sub(agents.len().saturating_mul(PREFETCH_AGENT_FRAMING_BYTES));
    for agent in agents {
        let blobs = if remaining_bytes == 0 {
            Vec::new()
        } else {
            selected_blobs(agent, remaining_bytes)
        };
        let mut pages = Vec::new();
        // One indexed read per agent, using the outline's exact ranges.
        if let (Some(start), Some(end)) = (
            blobs.iter().map(|blob| blob.sequence_start).min(),
            blobs.iter().map(|blob| blob.sequence_end).max(),
        ) {
            let events = store.load_session_events_for_agent_sequence_range(
                session_id,
                &agent.agent_id,
                start,
                end,
            )?;
            for blob in blobs {
                let entries = outline_blob_content_events(
                    events
                        .iter()
                        .filter(|event| {
                            event.sequence >= blob.sequence_start
                                && event.sequence <= blob.sequence_end
                        })
                        .cloned()
                        .collect(),
                )
                .into_iter()
                .filter(|event| {
                    event_belongs_to_external_import(imports.get(&agent.agent_id), event)
                })
                .filter_map(|event| page_entry_from_event(&event))
                .collect();
                let page = SessionHistoryBlobContentPage {
                    blob_id: blob.blob_id.clone(),
                    entries: chariox_kernel_base::boundary_helpers::coalesce_history_page_entries(
                        entries,
                    ),
                };
                let size = budget::json_byte_len(&page)?.saturating_add(1);
                if size <= remaining_bytes {
                    remaining_bytes -= size;
                    pages.push(page);
                }
            }
        }
        // Some(empty) acknowledges the request even when the budget is spent.
        agent.prefetched_blobs = Some(pages);
    }
    Ok(())
}

fn selected_blobs(
    agent: &SessionHistoryOutlineAgent,
    mut remaining_bytes: usize,
) -> Vec<&SessionHistoryOutlineBlob> {
    let mut selected = Vec::new();
    let mut ids = BTreeSet::new();
    for (index, turn) in agent.turns.iter().rev().enumerate() {
        // A character needs at least one byte on the wire. The read spans
        // the selected turns, so crossing a turn with an oversized answer
        // would still load it even if we omitted that answer from the reply.
        if turn
            .blobs
            .iter()
            .any(|blob| blob.total_chars > remaining_bytes)
        {
            break;
        }
        for blob in &turn.blobs {
            let latest_detail = index == 0
                && (blob.kind != crate::history::SessionHistoryEntryKind::UserPrompt
                    || blob.steering);
            if (latest_detail
                || blob.kind == crate::history::SessionHistoryEntryKind::ProviderOutput
                || blob.steering)
                && ids.insert(&blob.blob_id)
            {
                let Some(left) = remaining_bytes.checked_sub(blob.total_chars) else {
                    return selected;
                };
                remaining_bytes = left;
                selected.push(blob);
                if selected.len() == MAX_BLOB_CONTENTS_PER_REQUEST {
                    return selected;
                }
            }
        }
    }
    selected
}
